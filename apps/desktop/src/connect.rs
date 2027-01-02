//! Quick connect / paste-to-connect parsing (UI_SPEC §15). Turns user text into a validated SSH target and a
//! structured argument vector for the system `ssh` (v0.1 transport; russh replaces it in M06). Nothing here runs a shell.

use myxterm_l10n::tr;
use myxterm_sessions::{Entry, ProxyKind, SshOptions, X11Forward};
use myxterm_terminal::Command;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SshTarget {
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    pub jump: Option<String>,
    pub identity_file: Option<String>,
    /// Advanced settings of a saved session (terminal connection only; the Files panel never runs a remote command).
    pub options: SshOptions,
    /// The terminal type of a saved session (TERM-126), already checked; `None` = xterm-256color. Terminal only.
    pub term: Option<String>,
    /// The container of this host the tab is in, or whose log it shows (PROTO-104). Set only from the containers list,
    /// never read back from a command or saved.
    pub container: Option<Box<myxterm_containers::Place>>,
    /// Its session came from a team folder (TEAM-001): what the user's ssh config turns on for this name was never meant
    /// for a host that somebody else chose ([`Self::team_options`]).
    pub team: bool,
    /// The connection carries files only (SFTP-110): no terminal, no shell, nothing of the session that needs one. The
    /// value is this connection's own mark: it never shares one with a terminal tab, or with another files tab. Set only
    /// by [`Self::for_files`], never saved: what a tab is stays, whatever its session is set to meanwhile.
    pub files: Option<String>,
    /// Another tab was signing in at this target's control socket when this one started, or this one has no sign-in
    /// helper that could take its turn, so it has a socket of its own (BUG-340). Duplicates of the tab share it; never saved.
    pub apart: Option<String>,
    /// How this one connection becomes root, and the mark its question carries (AUTO-107). Made anew for each connection
    /// that a person is there for ([`crate::terminal_view::root_password::mark_for`]), never saved.
    pub root: Option<(
        myxterm_sshterm::root_step::How,
        myxterm_sshterm::root_step::Mark,
    )>,
}

/// A new mark for a connection that shares its socket with nobody before it ([`SshTarget::files`],
/// [`SshTarget::apart`]).
fn own_mark() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "{} {} {}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        since.as_nanos()
    )
}

/// A container tab's end of the way: "nginx", "nginx · logs".
pub(crate) fn container_words(p: &myxterm_containers::Place) -> String {
    match p.what {
        myxterm_containers::What::Shell => p.name.clone(),
        myxterm_containers::What::Logs => {
            tr!(
                ctx = "a tab that shows a container's log",
                "{name} \u{b7} logs",
                name = p.name
            )
        }
    }
}

/// The title of a container's tab on `host`. A tab shows the first words only, and those of a pod's whole way are the
/// same for all of them: the pod comes first there, then its log, then the way from the inside out.
pub(crate) fn container_title(host: &str, p: &myxterm_containers::Place) -> String {
    let myxterm_containers::Inside::Pod(pod) = &p.inside else {
        return format!("{host} \u{203a} {}", container_words(p));
    };
    let first = container_words(&myxterm_containers::Place {
        name: pod.pod.as_str().to_owned(),
        ..p.clone()
    });
    let (of, space, cluster) = (
        pod.container.as_str(),
        pod.namespace.as_str(),
        pod.context.as_str(),
    );
    format!("{first} \u{203a} {of} \u{203a} {space} \u{203a} {cluster} \u{203a} {host}")
}

impl SshTarget {
    /// Where a pane is, for every place that names one: [`Self::label`], and the container it is in
    /// ("ops@web-1 › nginx").
    pub fn place(&self) -> String {
        match &self.container {
            Some(p) => format!("{} \u{203a} {}", self.label(), container_words(p)),
            None => self.label(),
        }
    }

    /// What runs instead of the login shell: the container's command, else the session's own remote command.
    fn run(&self) -> Option<String> {
        match &self.container {
            Some(p) => Some(p.command()),
            None => self.remote_command().map(str::to_string),
        }
    }

    /// This target was made anew from its saved session: it stays in the container, or the session of tmux or
    /// Screen, that `current` is in.
    pub(crate) fn stay_in(&mut self, current: &SshTarget) {
        if current.files.is_some() {
            *self = self.for_files();
            return;
        }
        let command = current.options.remote_command.as_deref();
        if current.container.is_some() {
            self.container = current.container.clone();
            self.options.remote_command = None;
        } else if command.is_some_and(|c| {
            myxterm_tmux::target_of(c).is_some() || myxterm_tmux::screen::target_of(c).is_some()
        }) {
            self.options.remote_command = command.map(str::to_string);
        }
    }

    /// This target for a new connection that carries files only (SFTP-110): who, where, the way there and how to sign in
    /// stay; what only a terminal needs, or gives the server something of this computer, is left out.
    pub(crate) fn for_files(&self) -> SshTarget {
        let mut t = self.clone();
        t.files = Some(own_mark());
        t.apart = None;
        t.container = None;
        t.term = None;
        let o = &mut t.options;
        o.remote_command = None;
        o.forwards.clear();
        o.no_agent_forwarding();
        o.x11 = false;
        o.x11_trusted = false;
        o.x11_own = None;
        o.root_password = None;
        t.root = None;
        t
    }

    /// Whether a files-only connection can work here: the system's ssh hands its connection on through a control socket.
    pub(crate) fn can_carry_files(&self) -> Result<(), String> {
        if self.is_builtin() || control_dir().is_some() {
            return Ok(());
        }
        Err(tr!(
            "opening files without a terminal needs the built-in SSH engine here: turn it on in the session's Advanced SSH"
        )
        .into())
    }

    /// Everything between this computer and the host, to tell one way from another: for a person, and in full.
    pub(crate) fn way(&self) -> (String, String) {
        let o = &self.options;
        let mut words = self.label();
        if let Some(jump) = &self.jump {
            words = tr!("{target} via {jump}", target = words, jump = jump);
        }
        let proxy = (o.proxy.as_ref())
            .map(|p| format!("{:?} {}:{}", p.kind, p.host, p.port))
            .or_else(|| o.proxy_command.first().cloned());
        if let Some(proxy) = proxy {
            words = tr!("{target} via {jump}", target = words, jump = proxy);
        }
        let whole = (self.label(), &self.jump, &o.proxy, &o.proxy_command);
        (words, format!("{whole:?}"))
    }

    /// `user@host:port` for display (identity strip, tab title).
    pub fn label(&self) -> String {
        let mut s = String::new();
        if let Some(u) = &self.user {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(&self.host);
        if let Some(p) = self.port.filter(|p| *p != 22) {
            s.push_str(&format!(":{p}"));
        }
        s
    }

    /// Structured `ssh` invocation. `--` ends options, so a destination can never be read as an option.
    /// Options shared by the terminal and the Files panel, so OpenSSH's `%C` resolves to the same control socket.
    pub(crate) fn shared_options(&self) -> Vec<String> {
        let mut args = Vec::new();
        // SSH-010: terminal and Files go through the same proxy (Files never bypasses it). `from_entry` refuses a
        // proxy that can't be expressed (and a proxy with jump hosts), so the fail-closed value is only a backstop:
        // a proxied session never connects directly.
        let proxied = self.has_proxy();
        let proxy = match self.proxy_option() {
            Ok(v) if !(proxied && self.jump.is_some()) => v,
            _ => Some(FAIL_CLOSED.to_string()),
        };
        if let Some(dir) = control_dir() {
            // A proxied session never shares a master with a direct one (or with another route) to the same
            // user@host:port: `%C` doesn't cover the ProxyCommand, so a proxied session's socket is named after
            // a hash of its route and destination instead (`p` + 40 hex, as long as `%C`) (R1 B3).
            // X11 (X11_R1 M1): OpenSSH's master does the X11 setup for every session it carries, with its own
            // ForwardX11Trusted and DISPLAY, and `%C` doesn't cover them. So each X11 mode + display gets its own master:
            // an untrusted tab never rides a trusted master, and an X11 tab never rides one without X11.
            let x11 = self.system_x11().control_key();
            let name = match (&proxy, &x11) {
                (Some(v), _) => format!(
                    "p{}",
                    route_tag(&format!(
                        "{v}\0{}\0{}{}",
                        self.destination(),
                        self.port.unwrap_or(22),
                        x11.as_deref().map(|k| format!("\0{k}")).unwrap_or_default()
                    ))
                ),
                (None, Some(k)) => format!(
                    "x{}",
                    route_tag(&format!(
                        "x11\0{k}\0{}\0{}",
                        self.destination(),
                        self.port.unwrap_or(22)
                    ))
                ),
                (None, None) => "%C".to_string(),
            };
            // #346: a session with legacy algorithms never shares a master with one without them (or with other
            // switches): `%C` doesn't cover the algorithm options, and a modern tab must not ride a connection that
            // was set up with SHA-1 key exchange.
            let mut legacy = self.legacy_options();
            // SSH-103: ssh's master sends its own variables with every session it carries.
            legacy.extend(self.env_option());
            // Issue #335: the tab that runs forwards is always its own master (never a client of another tab's
            // master, which would keep its listeners after this tab closes), and no other tab rides it.
            let forwards = self.forward_args();
            let name = if legacy.is_empty() && forwards.is_empty() {
                name
            } else {
                format!(
                    "{}{}",
                    if forwards.is_empty() { "l" } else { "f" },
                    route_tag(&format!(
                        "legacy\0{}\0fwd\0{}\0{name}\0{}\0{}",
                        legacy.join("\0"),
                        forwards.join("\0"),
                        self.destination(),
                        self.port.unwrap_or(22)
                    ))
                )
            };
            // SFTP-110: a files-only connection is nobody else's.
            let name = match &self.files {
                Some(mark) => format!("s{}", route_tag(&format!("files\0{mark}\0{name}"))),
                None => name,
            };
            let name = match &self.apart {
                Some(mark) => format!("a{}", route_tag(&format!("apart\0{mark}\0{name}"))),
                None => name,
            };
            args.extend([
                "-o".to_string(),
                format!("ControlPath={}/{name}", dir.display()),
            ]);
        }
        if let Some(p) = self.port {
            args.extend(["-p".to_string(), p.to_string()]);
        }
        for o in self.team_options() {
            args.extend(["-o".to_string(), o]);
        }
        match &proxy {
            // ProxyCommand before anything that could set ProxyJump: OpenSSH keeps the first of the two (R1 B1).
            Some(v) => args.extend(["-o".to_string(), format!("ProxyCommand={v}")]),
            None => {
                if let Some(j) = &self.jump {
                    args.extend(["-J".to_string(), j.clone()]);
                }
            }
        }
        if let Some(i) = &self.identity_file {
            args.extend(["-i".to_string(), i.clone()]);
        }
        // SSH-006. Checked by `from_entry`; the same call decides there, so nothing is left out here in silence.
        if let Some(c) = &self.options.certificate_file
            && let Ok(o) = myxterm_tunnels::certificate_option(c)
        {
            args.extend(["-o".to_string(), o]);
        }
        // #346: the session's legacy algorithms, also for the Files panel (it may open the connection itself). Target
        // only: options given on the command line apply to the destination, not to `-J` jump hosts (ssh(1),
        // ProxyJump), which keep the user's own ssh_config.
        for o in self.legacy_options() {
            args.extend(["-o".to_string(), o]);
        }
        if let Some(o) = self.env_option() {
            args.extend(["-o".to_string(), o]);
        }
        // SFTP-110: with it on in the ssh config, ssh goes to the background and outlives its tab, and `-O` refuses to
        // work. So it is off for whatever is run for these files.
        if self.files.is_some() && ssh_can_fork_by_config() {
            args.extend(["-o".to_string(), NO_FORK.to_string()]);
        }
        args
    }

    /// Switched off by name for a session of a team, unless the person has switched it on in this session: `Host *` in the
    /// ssh config may forward the agent, X11, ports or a Kerberos ticket to every host (review M5). `ClearAllForwardings`
    /// would also clear the session's own forwards, so with some the config's come along: [`Self::allowed`] stops it then
    /// (review R2 N1).
    fn team_options(&self) -> Vec<String> {
        if !self.team {
            return Vec::new();
        }
        let o = &self.options;
        let mut out = Vec::new();
        if !o.agent_forwarding {
            out.push("ForwardAgent=no".to_string());
        }
        if o.x11_mode() == X11Forward::Off {
            out.push("ForwardX11=no".to_string());
        }
        if o.forwards.is_empty() {
            out.push(CLEAR_FORWARDS.to_string());
        }
        out.extend(["GSSAPIDelegateCredentials=no", "Tunnel=no"].map(str::to_string));
        out
    }

    /// What ssh may do for this session besides signing in, when a team chose the host and the system's ssh, which reads the
    /// person's config, connects: `myxterm_tunnels::config_check` refuses the rest. `None`: nothing to look at.
    pub(crate) fn allowed(&self) -> Option<myxterm_tunnels::config_check::Allowed> {
        (self.team && !self.is_builtin()).then(|| myxterm_tunnels::config_check::Allowed {
            agent: self.options.agent_forwarding,
            x11: self.options.x11_mode() != X11Forward::Off,
            forwards: self.forward_args(),
        })
    }

    /// For the connections beside a team session's tab (Files, a terminal in a folder, mosh): they carry none of its
    /// forwards, so the config's are cleared with them.
    fn clear_forwards(&self) -> Option<&'static str> {
        (self.team && !self.options.forwards.is_empty()).then_some(CLEAR_FORWARDS)
    }

    /// `-L spec`, `-R spec`, `-D spec` for this tab's forwards (issue #335), as separate argv elements.
    fn forward_args(&self) -> Vec<String> {
        self.options
            .forwards
            .iter()
            .flat_map(|f| [format!("-{}", f.kind.letter()), f.openssh_spec()])
            .collect()
    }

    /// The engine's rules for this tab's forwards (issue #335).
    pub fn forward_rules(&self) -> Vec<myxterm_sshterm::ForwardRule> {
        use myxterm_sessions::ForwardKind as K;
        use myxterm_sshterm::RuleKind;
        self.options
            .forwards
            .iter()
            .map(|f| myxterm_sshterm::ForwardRule {
                kind: match f.kind {
                    K::Local => RuleKind::Local,
                    K::Remote => RuleKind::Remote,
                    K::Dynamic => RuleKind::Dynamic,
                },
                bind: f.bind.clone(),
                port: f.port,
                to_host: f.to_host.clone(),
                to_port: f.to_port,
                label: f.label(),
            })
            .collect()
    }

    /// The session's legacy switches for the built-in engine (#346).
    pub fn legacy(&self) -> myxterm_ssh::LegacyAlgorithms {
        legacy_algorithms(&self.options.legacy)
    }

    /// `KexAlgorithms=+…` and friends for system OpenSSH, in a fixed order; empty when no switch is on.
    /// `SetEnv="A=1" "B=2"` (SSH-103): one option, since ssh takes the first `SetEnv` only. [`from_entry`] refuses values
    /// that need more than the quotes.
    fn env_option(&self) -> Option<String> {
        let env = &self.options.env;
        let quoted: Vec<String> = env.iter().map(|e| format!("\"{e}\"")).collect();
        (!env.is_empty()).then(|| format!("SetEnv={}", quoted.join(" ")))
    }

    fn legacy_options(&self) -> Vec<String> {
        self.legacy().openssh_options()
    }

    /// The session goes through a SOCKS5/HTTP proxy or a ProxyCommand.
    pub fn has_proxy(&self) -> bool {
        self.options.proxy.is_some() || !self.options.proxy_command.is_empty()
    }

    /// The system-OpenSSH `ProxyCommand` value for this session's proxy, if any. OpenSSH expands `%` tokens in it
    /// and runs it with the user's shell (`$SHELL -c "exec ..."`), so no user text ever reaches the shell (R1 B5):
    /// - SOCKS5/HTTP: `<this executable> --proxy-connect <socks5|http> <host> <port> %h %p`. Host is letters, digits
    ///   and `. - _ :` only, port digits. No proxy sign-in here: proxy passwords need the built-in engine.
    /// - A ProxyCommand argv: `<this executable> --proxy-exec <hex argv> %h %p`. The helper decodes the argv and
    ///   starts it with no shell (exec on Unix); `%r` is filled in here from the session's user.
    ///
    /// `%h`/`%p` come from OpenSSH's own destination, which MyXterm validated (OpenSSH also refuses shell
    /// metacharacters in names it expands); the helpers check them again.
    pub fn proxy_option(&self) -> Result<Option<String>, String> {
        let o = &self.options;
        if !self.has_proxy() {
            return Ok(None);
        }
        let exe = std::env::current_exe().map_err(|e| {
            tr!(
                "can't find MyXterm's own program for the proxy helper: {e}",
                e = e
            )
        })?;
        let exe = quote_program(&exe)?;
        if let Some(p) = &o.proxy {
            if !myxterm_sessions::valid_proxy_host(&p.host) || p.port == 0 {
                return Err(tr!("invalid proxy host or port").into());
            }
            let kind = match p.kind {
                ProxyKind::Socks5 => "socks5",
                ProxyKind::Http => "http",
            };
            return Ok(Some(format!(
                "{exe} --proxy-connect {kind} {} {} %h %p",
                p.host, p.port
            )));
        }
        // Not verified on Windows yet (cmd.exe quoting, no exec): refused there until a Windows CI job runs it
        // (SSH_PROXIES_R2 S1). The built-in engine runs a ProxyCommand on every OS without any shell.
        if cfg!(windows) {
            return Err(tr!(
                "a proxy command with the system OpenSSH engine isn't supported on Windows yet: use the built-in engine"
            )
            .into());
        }
        myxterm_sessions::validate_proxy_command(&o.proxy_command)?;
        let user = self
            .user
            .clone()
            .or_else(local_user)
            .ok_or(tr!("no user name for %r: set Username in the session"))?;
        let argv = myxterm_ssh::proxy::fill_user(&o.proxy_command, &user)?;
        let hex = myxterm_ssh::proxy::encode_argv(&argv)?;
        Ok(Some(format!("{exe} --proxy-exec {hex} %h %p")))
    }

    fn destination(&self) -> String {
        match &self.user {
            Some(u) => format!("{u}@{}", self.host),
            None => self.host.clone(),
        }
    }

    /// Structured `ssh` invocation. `--` ends options, so a destination can never be read as an option.
    /// The terminal's connection is an OpenSSH master (private control socket), so the Files panel reuses its
    /// authentication instead of asking for passwords or MFA codes again.
    pub fn command(&self) -> Command {
        let mut args = self.shared_options();
        let o = &self.options;
        let mut opt = |k: &str, v: String| args.extend(["-o".to_string(), format!("{k}={v}")]);
        if o.compression {
            opt("Compression", "yes".into()); // l10n: not-ui ssh option name
        }
        let x11 = self.system_x11();
        let mut env = Vec::new();
        if let Some(display) = &x11.display {
            // Explicit both ways: distributions disagree on the ForwardX11Trusted default (Debian: yes).
            opt("ForwardX11", "yes".into());
            let trusted = x11.mode == X11Forward::Trusted;
            opt(
                "ForwardX11Trusted",
                if trusted { "yes" } else { "no" }.into(),
            );
            env.push(("DISPLAY".to_string(), display.clone()));
            // ssh runs xauth for the cookie; without XAUTHORITY xauth reads $HOME/.Xauthority. Name the real home's
            // file (myxterm_paths), so both engines read the same file even if this process runs with another HOME.
            if let Some(f) = xauthority_default() {
                env.push(("XAUTHORITY".to_string(), f));
            }
        }
        if o.agent_forwarding {
            // It can't ask or choose keys, so what needs that never gets here ([`Self::system_agent`]); `no` is the backstop.
            let on = !o.agent_needs_builtin();
            opt("ForwardAgent", if on { "yes" } else { "no" }.into());
        }
        if let Some(s) = o.keepalive_secs {
            opt("ServerAliveInterval", s.to_string());
        }
        if let Some(s) = o.connect_timeout_secs {
            opt("ConnectTimeout", s.to_string());
        }
        let command = match &self.container {
            Some(p) => Some(p.command()),
            None => o.remote_command.clone(),
        };
        if let Some(cmd) = command {
            // One argv element; OpenSSH hands it to the remote login shell. Nothing is interpreted locally.
            opt("RemoteCommand", cmd);
            opt("RequestTTY", "yes".into());
        }
        // Issue #335: the session's forwards (only on the tab that owns them). A forward that can't start is ssh's
        // warning in the terminal, never the end of it.
        let forwards = self.forward_args();
        if !forwards.is_empty() {
            args.extend(["-o".to_string(), "ExitOnForwardFailure=no".to_string()]);
            args.extend(forwards.iter().cloned());
        }
        if self.files.is_some() {
            // No session at all, whatever the user's ssh config sets for this host: ssh signs in and holds the
            // connection for the files, until its tab closes.
            args.extend(["-N".to_string(), "-T".to_string()]);
            for o in [
                "RemoteCommand=none",
                "RequestTTY=no",
                CLEAR_FORWARDS,
                "ForwardAgent=no",
                "ForwardX11=no",
                // Nothing of this computer goes to the server, no network device, and no program runs here for it.
                "GSSAPIDelegateCredentials=no",
                "Tunnel=no",
                "PermitLocalCommand=no",
                "ControlMaster=yes",
                "ControlPersist=no",
            ] {
                args.extend(["-o".to_string(), o.to_string()]);
            }
        } else if control_dir().is_some() {
            args.extend([
                "-o".into(),
                "ControlMaster=auto".into(),
                "-o".into(),
                // A master that runs forwards ends with its tab (and the Files client on it), not 15 s later.
                if forwards.is_empty() {
                    "ControlPersist=15"
                } else {
                    "ControlPersist=no"
                }
                .into(),
            ]);
        }
        // OpenSSH sends the TERM of its own environment in the pty-req (TERM-126). A structured value, never a shell word.
        if let Some(t) = &self.term {
            env.push(("TERM".to_string(), t.clone()));
        }
        args.push("--".into());
        args.push(self.destination());
        Command {
            program: Some(crate::platform::ssh_program()),
            args,
            env,
            ..Default::default()
        }
    }

    /// X11 forwarding for the system OpenSSH engine, decided from the environment without network probes or `stat`s
    /// outside the X socket folders (it runs on the UI thread).
    pub fn system_x11(&self) -> SystemX11 {
        match self.options.x11_mode() {
            X11Forward::Off => SystemX11::off(),
            m => SystemX11::decide(m, &myxterm_ssh::x11::detect::detect(false)),
        }
    }

    /// The terminal command for "Open terminal here" (SFTP-105): the same connection options (so it reuses the
    /// control master: no second sign-in), a TTY, and a constant remote command that `cd`s into `dir` (sent as base64
    /// data, never quoted into the command line: design review R1 B2) and starts the login shell. A saved session's own remote
    /// command is left out for this pane, and `RemoteCommand=none` overrides one from the user's ssh config (minor 14).
    pub fn command_in_dir(&self, dir: &str) -> Option<Command> {
        let remote = myxterm_files::terminal_here_command(dir)?;
        let mut cmd = self.command();
        let mut args = Vec::with_capacity(cmd.args.len() + 4);
        let mut it = cmd.args.drain(..).peekable();
        let ours = |v: &str| {
            let v = v.to_ascii_lowercase();
            v.starts_with("remotecommand=") || v.starts_with("requesttty=")
        };
        while let Some(a) = it.next() {
            if a == "-o" && it.peek().is_some_and(|v| ours(v)) {
                it.next();
                continue;
            }
            if a.strip_prefix("-o").is_some_and(ours) {
                continue;
            }
            if a == "--" {
                args.extend(["-o".to_string(), "RemoteCommand=none".to_string()]);
                if let Some(c) = self.clear_forwards() {
                    args.extend(["-o".to_string(), c.to_string()]);
                }
                args.push("-t".to_string());
                args.push(a);
                args.extend(it.by_ref());
                break;
            }
            args.push(a);
        }
        drop(it);
        args.push(remote);
        cmd.args = args;
        Some(cmd)
    }

    /// How the Files panel reaches this host through the terminal's connection; `None` without a safe control dir.
    /// System ssh panes to one destination share a control master (`ControlPersist`), so a pane's hang-up leaves
    /// it running. The identity of that master: equal for every pane, Files and duplicate that would reuse it.
    pub fn control_key(&self) -> Option<String> {
        (!self.is_builtin() && control_dir().is_some()).then(|| {
            format!(
                "{}\0{}",
                self.shared_options().join("\0"),
                self.destination()
            )
        })
    }

    /// Whose sign-in `cmd`, made from this target, is at its control socket (BUG-340): alone there, or beside a master
    /// that is up. While another tab is signing in at the same socket this one gets a socket of its own: only one of two
    /// that sign in at once becomes the master, and nobody could tell whether the other one's password was right.
    #[cfg(unix)]
    pub(crate) fn sign_in_at(
        &mut self,
        dir: &std::path::Path,
        cmd: &mut Command,
    ) -> myxterm_sshterm::system::At {
        use myxterm_sshterm::sole::{Doubt, Place, Turn};
        let mut at = myxterm_sshterm::system::At {
            doubt: Some(Doubt::Busy),
            persists: !cmd.args.iter().any(|a| a == "ControlPersist=no"),
            ..Default::default()
        };
        // Two names can share a lock file: another name then.
        for _ in 0..4 {
            let Some(key) = self.control_key() else { break };
            let here = Place::new(dir, key);
            let turn = here.turn();
            if matches!(turn, Turn::Busy) {
                self.own_socket(cmd);
                continue;
            }
            at.place = Some(here);
            at.doubt = match turn {
                Turn::Sole(sole) => {
                    at.sole = Some(sole);
                    None
                }
                Turn::Unknown => Some(Doubt::NoLocks),
                // It rides the master and is asked nothing.
                _ => None,
            };
            break;
        }
        at
    }

    /// Gives this tab, and `cmd` made from it, a control socket that no other tab has.
    #[cfg(unix)]
    pub(crate) fn own_socket(&mut self, cmd: &mut Command) {
        self.apart = Some(own_mark());
        let is_path = |a: &String| a.starts_with("ControlPath=");
        let new = self.shared_options().into_iter().find(is_path);
        if let (Some(old), Some(new)) = (cmd.args.iter_mut().find(|a| is_path(a)), new) {
            *old = new;
        }
    }

    /// `ssh <ControlPath…> -O exit -- dest`: ends the shared master (tab menu Disconnect of its last pane), so a
    /// disconnected PROD host leaves no signed-in connection behind. Structured arguments, no shell.
    pub fn control_exit_args(&self) -> Option<Vec<String>> {
        self.control_key()?;
        let mut args = self.shared_options();
        args.extend(["-O".into(), "exit".into(), "--".into(), self.destination()]);
        Some(args)
    }

    pub fn files_remote(&self) -> Option<myxterm_files::Remote> {
        control_dir()?;
        let mut options = self.shared_options();
        if let Some(c) = self.clear_forwards() {
            options.extend(["-o".to_string(), c.to_string()]);
        }
        Some(myxterm_files::Remote {
            options,
            destination: self.destination(),
            label: self.label(),
        })
    }
}

const NO_AGENT: &str = "ForwardAgent=no";

/// `args` as they were before [`SshTarget::system_agent`] turned forwarding off.
pub(crate) fn without_no_agent(mut args: Vec<String>) -> Vec<String> {
    if args.first().is_some_and(|a| a == "-o") && args.get(1).is_some_and(|a| a == NO_AGENT) {
        args.drain(..2);
    }
    args
}

/// OpenSSH's `ForkAfterAuthentication` (`ssh -f` from the config).
const NO_FORK: &str = "ForkAfterAuthentication=no";

/// Whether the system's ssh knows [`NO_FORK`]. It must not be told otherwise: an option it doesn't know ends it, and
/// `IgnoreUnknown` on the command line would replace the one in the person's own config. Read once (`ssh -V`, some
/// milliseconds), when the first files-only connection of the system engine is made.
fn ssh_can_fork_by_config() -> bool {
    static KNOWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KNOWS.get_or_init(|| {
        use myxterm_spawn_lock::RunElsewhere as _;
        let program = crate::platform::ssh_program();
        // Windows' ssh carries no files-only connection ([`SshTarget::can_carry_files`]).
        if cfg!(windows) || program.is_empty() {
            return false;
        }
        // It prints it on stderr.
        std::process::Command::new(program)
            .arg("-V")
            .stdin(std::process::Stdio::null())
            .output_elsewhere()
            .is_ok_and(|o| knows_no_fork(&String::from_utf8_lossy(&o.stderr)))
    })
}

/// Whether the ssh whose `-V` says `text` is OpenSSH 8.7 or newer, the first with the option.
fn knows_no_fork(text: &str) -> bool {
    let Some(rest) = text.trim_start().strip_prefix("OpenSSH_") else {
        return false;
    };
    let mut n = rest
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .split(|c: char| !c.is_ascii_digit())
        .map(|n| n.parse::<u32>().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0)) >= (8, 7)
}

/// `XAUTHORITY` for the ssh child when this process has none: `~/.Xauthority` in the real home.
fn xauthority_default() -> Option<String> {
    if std::env::var_os("XAUTHORITY").is_some_and(|v| !v.is_empty()) {
        return None; // inherited as is
    }
    myxterm_ssh::x11::xauth::default_file()?
        .to_str()
        .map(str::to_string)
}

/// What the system OpenSSH engine does about X11 for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemX11 {
    /// The mode the session asks for (`Off` when it doesn't).
    pub mode: X11Forward,
    /// `DISPLAY` for the ssh child; `None` = no X11 option is passed.
    pub display: Option<String>,
    /// One dim line for the pane before ssh's own output.
    pub notice: Option<String>,
    /// XQuartz is installed but not running: the pane offers "Start XQuartz".
    pub start_xquartz: bool,
}

/// The dim lines drawn into the terminal grid before a system-ssh session: English ASCII in every UI language, like
/// the remote text around them (review M9).
fn grid_notice_available(name: &str, line: &str) -> String {
    // l10n: not-ui drawn into the terminal grid
    format!("X11 forwarding ({name}) to {line}.")
}

fn grid_notice_unavailable(reason: &str) -> String {
    // l10n: not-ui drawn into the terminal grid
    format!("X11 forwarding unavailable: {reason}. Connecting without it.")
}

impl SystemX11 {
    fn off() -> SystemX11 {
        SystemX11 {
            mode: X11Forward::Off,
            display: None,
            notice: None,
            start_xquartz: false,
        }
    }

    /// Pure: the session's mode and a detection result.
    pub fn decide(mode: X11Forward, status: &myxterm_ssh::X11Status) -> SystemX11 {
        if mode == X11Forward::Off {
            return SystemX11::off();
        }
        let name = if mode == X11Forward::Trusted {
            "trusted"
        } else {
            "untrusted"
        };
        match status {
            myxterm_ssh::X11Status::Available { display, .. } => SystemX11 {
                mode,
                display: Some(display.raw.clone()),
                notice: Some(grid_notice_available(name, &status.line())),
                start_xquartz: false,
            },
            myxterm_ssh::X11Status::Unavailable { reason, why } => SystemX11 {
                mode,
                display: None,
                notice: Some(grid_notice_unavailable(reason)),
                start_xquartz: *why == myxterm_ssh::X11Why::XQuartzStopped,
            },
        }
    }

    /// What separates control masters: the mode and display, when X11 is forwarded.
    fn control_key(&self) -> Option<String> {
        let d = self.display.as_ref()?;
        let m = if self.mode == X11Forward::Trusted {
            "trusted"
        } else {
            "untrusted"
        };
        Some(format!("{m}\0{d}"))
    }
}

/// The session editor's one-line form of a ProxyCommand argv (SSH-010): words split at unquoted whitespace;
/// `'...'` and `"..."` group (no escapes inside, so Windows paths keep their backslashes); quoted parts next to each
/// other join into one word. This only builds the list: nothing is ever run through a shell.
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' | '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some(q) if q == ch => break,
                        Some(o) => word.push(o),
                        None => return Err(tr!("unclosed {ch} in the proxy command", ch = ch)),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        out.push(word);
    }
    Ok(out)
}

/// The inverse of [`split_args`], for showing a saved argv in the editor.
pub fn join_args(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if !a.is_empty()
                && !a
                    .chars()
                    .any(|c| c.is_whitespace() || c == '\'' || c == '"')
            {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', "'\"'\"'"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const CLEAR_FORWARDS: &str = "ClearAllForwardings=yes"; // l10n: not-ui ssh option

/// A ProxyCommand that fails without connecting (backstop for a proxy that can't be expressed; see `proxy_option`).
const FAIL_CLOSED: &str = if cfg!(windows) {
    "cmd.exe /c exit 1" // l10n: not-ui shell command
} else {
    "false"
};

/// MyXterm's own executable as the first ProxyCommand word (R1 B5, S4). OpenSSH expands `%` tokens and then hands
/// the string to the user's shell, so the path must be absolute (never resolved against ssh's working directory),
/// still exist (not replaced by an update: Linux reports `... (deleted)`), and use only characters that mean nothing
/// to any shell inside quotes: letters, digits, space and `/ . _ - + , : @`. It is single-quoted on Unix and
/// double-quoted on Windows (`\` allowed there; `%` and `"` refused, since cmd.exe would expand `%NAME%`).
pub(crate) fn quote_program(exe: &std::path::Path) -> Result<String, String> {
    if !exe.is_absolute() {
        return Err(tr!(
            "MyXterm's program path isn't absolute; use the built-in SSH engine for proxies"
        )
        .into());
    }
    if !exe.is_file() {
        return Err(tr!(
            "MyXterm's program path no longer exists (replaced by an update? restart MyXterm); use the built-in SSH engine for proxies"
        )
        .into());
    }
    let s = exe.to_str().ok_or_else(|| {
        tr!("MyXterm's program path isn't valid text; use the built-in SSH engine for proxies")
    })?;
    let safe = |c: char| c.is_ascii_alphanumeric() || " /._-+,:@".contains(c);
    if cfg!(windows) {
        if !s.chars().all(|c| safe(c) || matches!(c, '\\' | '(' | ')')) {
            return Err(tr!(
                "MyXterm's program path has characters that can't be quoted safely; use the built-in SSH engine for proxies"
            )
            .into());
        }
        return Ok(format!("\"{s}\""));
    }
    if !s.chars().all(safe) {
        return Err(tr!(
            "MyXterm's program path has characters that can't be quoted safely for every shell; use the built-in SSH engine for proxies"
        )
        .into());
    }
    Ok(format!("'{s}'"))
}

/// Short tag of a proxy route, for the control socket name (R1 B3).
fn route_tag(route: &str) -> String {
    myxterm_ssh::proxy::route_tag(route)
}

/// Private directory for OpenSSH control sockets: owned by the user, mode 0700, short enough for the 104-byte
/// Unix-socket limit. `None` (multiplexing off) if any check fails; never an unsafe shared location.
#[cfg(unix)]
pub fn control_dir() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    use std::sync::OnceLock;
    static DIR: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let home = myxterm_paths::home_dir()?;
        let uid = std::fs::metadata(&home).ok()?.uid();
        // A long home or temp path (macOS $TMPDIR is ~50 bytes) would overflow the socket path: the first candidate
        // short enough wins. /tmp is shared, but the ownership and mode checks below refuse a directory someone else made.
        // Sockets are runtime files: a portable copy keeps them out of its data folder (a FAT/exFAT stick can't hold a
        // socket) and out of the profile, in the temp directory only (APP-101).
        let layout = myxterm_paths::layout();
        let cache = layout
            .cache_dir()
            .filter(|_| !layout.is_portable())
            .map(|c| c.join("cm"));
        let dir = pick_control_dir(cache.into_iter().chain([
            std::env::temp_dir().join(format!("myxterm-cm-{uid}")),
            std::path::PathBuf::from(format!("/tmp/myxterm-cm-{uid}")),
        ]))?;
        private_dir(&dir, uid).then_some(dir)
    })
    .clone()
}

/// Makes `dir` a private (0700) directory of `uid`, or says no. Checked before anything is changed (F-SEC-5): a name
/// another local user planted in shared /tmp (a symlink to one of the victim's own directories, or their own
/// directory) is refused without a `chmod`, which would follow the link and lock the victim out of the target. A new
/// directory is created 0700 from the start; only a real directory we own is ever tightened. Between the check and
/// the `chmod` nobody else can swap our directory: /tmp is sticky, the other candidates are inside the user's own
/// directories.
#[cfg(unix)]
fn private_dir(dir: &std::path::Path, uid: u32) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let ours = |m: &std::fs::Metadata| m.is_dir() && m.uid() == uid;
    match std::fs::symlink_metadata(dir) {
        Ok(m) if !ours(&m) => return false,
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent()
                && std::fs::create_dir_all(parent).is_err()
            {
                return false;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(dir) {
                // Lost a race with someone creating the name: checked again below like any existing one.
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return false,
            }
        }
        Err(_) => return false,
    }
    let Ok(m) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if !ours(&m) {
        return false;
    }
    if m.mode() & 0o077 != 0
        && std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_err()
    {
        return false;
    }
    std::fs::symlink_metadata(dir).is_ok_and(|m| ours(&m) && m.mode() & 0o077 == 0)
}

/// The first directory whose control sockets, including OpenSSH's temporary suffix, fit the 104-byte `sun_path`.
/// Both `%C` and our proxy/X11 route names are 40 bytes. OpenSSH first binds `<path>.<16 random characters>`;
/// counting only the final socket name would accept a directory that still makes the SSH process exit.
#[cfg(unix)]
fn pick_control_dir(
    candidates: impl IntoIterator<Item = std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    const SOCKET_PATH_CAPACITY: usize = 104;
    const CONTROL_NAME_BYTES: usize = 40;
    const TEMP_SUFFIX_BYTES: usize = 1 + 16;
    candidates.into_iter().find(|d| {
        d.as_os_str().len() + 1 + CONTROL_NAME_BYTES + TEMP_SUFFIX_BYTES < SOCKET_PATH_CAPACITY
    })
}

#[cfg(not(unix))]
pub fn control_dir() -> Option<std::path::PathBuf> {
    None // Windows OpenSSH has no ControlMaster; the russh transport (M06) provides sharing there.
}

pub(crate) fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

/// Why nothing may connect saved session `e` with nobody there to answer (issue #465): it asks who signs in each time.
pub(crate) fn asks_each_time(e: &Entry) -> Result<(), String> {
    seen_once(e)?;
    if e.kind == myxterm_sessions::Kind::Ssh && e.ssh.ask_sign_in {
        return Err(tr!(
            "\"{name}\" asks who signs in on every connect, so it can only be opened by hand",
            name = e.name
        ));
    }
    Ok(())
}

/// Why team session `e` may not connect yet (TEAM-001, review Q4): nobody here has been shown where it leads. Every
/// function that makes a connection of a saved session calls this, so no way to open one goes around the question.
pub(crate) fn seen_once(e: &Entry) -> Result<(), String> {
    match &e.team {
        Some(m) if m.ask == myxterm_sessions::Ask::New => Err(tr!(
            safety,
            "\"{name}\" is new from your team: open it once by hand first",
            name = e.name
        )),
        _ => Ok(()),
    }
}

/// The same for whatever connects with nobody there to ask: also a place that the team has changed waits for a person.
pub(crate) fn team_settled(e: &Entry) -> Result<(), String> {
    seen_once(e)?;
    match &e.team {
        Some(m) if m.ask == myxterm_sessions::Ask::Changed => Err(tr!(
            safety,
            "your team has moved \"{name}\" to another place: open it by hand to decide",
            name = e.name
        )),
        _ => Ok(()),
    }
}

pub(crate) fn valid_user(u: &str) -> bool {
    // `@` is allowed (issue #261, BUG-132): e-mail-style names (`a@b.com`) and bastion/PAM gateways that carry the
    // target in the user name (`admin@target`). `user@host` is split at the last `@`, here and by OpenSSH (`ssh`,
    // `-J`, `sftp`), so such a name still reaches the server whole. Never whitespace, a control or shell character,
    // or a leading `-`.
    !u.is_empty()
        && u.len() <= 255
        && !u.starts_with('-')
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '\\' | '@'))
}

/// `[user@]host[:port]` or `[user@][ipv6]:port`.
pub(crate) fn parse_destination(d: &str) -> Result<(Option<String>, String, Option<u16>), String> {
    let (user, rest) = match d.rsplit_once('@') {
        Some((u, r)) => (Some(u.to_string()), r),
        None => (None, d),
    };
    if let Some(u) = &user
        && !valid_user(u)
    {
        return Err(tr!("invalid user name `{u}`", u = u));
    }
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (h, after) = inner
            .split_once(']')
            .ok_or(tr!("unclosed `[` in IPv6 address"))?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(
                p.parse::<u16>()
                    .map_err(|_| tr!("invalid port `{p}`", p = p))?,
            ),
            None if after.is_empty() => None,
            None => return Err(tr!("unexpected text after `]`").into()),
        };
        (h.to_string(), port)
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':').unwrap_or((rest, ""));
        (
            h.to_string(),
            Some(
                p.parse::<u16>()
                    .map_err(|_| tr!("invalid port `{p}`", p = p))?,
            ),
        )
    } else {
        (rest.to_string(), None)
    };
    if !valid_host(&host) {
        return Err(tr!("invalid host `{host}`", host = host));
    }
    Ok((user, host, port))
}

/// Accepts `user@host`, `user@host:2222`, `ssh://user@host:2222`, and `ssh [-p N] [-l user] [-J jump] [-i key] user@host`.
/// Rejects everything else with a reason (never silently ignores an option that changes security, UI_SPEC §15).
pub fn parse(input: &str) -> Result<SshTarget, String> {
    // Only the first line counts: a paste can never press Enter for the user.
    let line = input.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return Err(tr!("type a host, e.g. admin@10.0.0.1").into());
    }
    if let Some(rest) = line.strip_prefix("ssh://") {
        let dest = rest.trim_end_matches('/');
        let (user, host, port) = parse_destination(dest)?;
        return Ok(SshTarget {
            user,
            host,
            port,
            ..SshTarget::default()
        });
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    let words: &[&str] = if words.first() == Some(&"ssh") {
        &words[1..]
    } else {
        &words
    };
    let mut t = SshTarget::default();
    let mut login: Option<String> = None;
    let mut it = words.iter();
    let mut dest: Option<&str> = None;
    while let Some(w) = it.next() {
        match *w {
            "-p" => {
                let v = it.next().ok_or(tr!("-p needs a port"))?;
                t.port = Some(v.parse().map_err(|_| tr!("invalid port `{v}`", v = v))?);
            }
            "-l" => login = Some(it.next().ok_or(tr!("-l needs a user"))?.to_string()),
            "-J" => {
                let v = it.next().ok_or(tr!("-J needs a jump host"))?;
                for hop in v.split(',') {
                    parse_destination(hop)?;
                }
                t.jump = Some((*v).to_string());
            }
            "-i" => {
                t.identity_file = Some(it.next().ok_or(tr!("-i needs a key file"))?.to_string())
            }
            "--" => {
                dest = it.next().copied();
                break;
            }
            w if w.starts_with('-') => {
                return Err(tr!(
                    "option `{w}` isn't supported in quick connect (use a saved session)",
                    w = w
                ));
            }
            w => {
                if dest.is_some() {
                    return Err(tr!("a remote command isn't allowed in quick connect").into());
                }
                dest = Some(w);
            }
        }
    }
    if it.next().is_some() {
        return Err(tr!("a remote command isn't allowed in quick connect").into());
    }
    let (user, host, port) = parse_destination(dest.ok_or(tr!("no destination host"))?)?;
    t.host = host;
    t.user = user.or(login);
    if t.port.is_none() {
        t.port = port;
    }
    if let Some(u) = &t.user
        && !valid_user(u)
    {
        return Err(tr!("invalid user name `{u}`", u = u));
    }
    Ok(t)
}

/// The free-text fields of a session that are checked for length and control characters.
#[derive(Clone, Copy)]
enum TextField {
    KeyFile,
    CertificateFile,
    RemoteCommand,
}

fn clean_text(what: TextField, v: &str, max: usize) -> Result<(), String> {
    if v.len() > max {
        return Err(match what {
            TextField::KeyFile => tr!("key file is too long (max {max} characters)", max = max),
            TextField::CertificateFile => {
                tr!(
                    "certificate file is too long (max {max} characters)",
                    max = max
                )
            }
            TextField::RemoteCommand => {
                tr!(
                    "remote command is too long (max {max} characters)",
                    max = max
                )
            }
        });
    }
    if v.chars().any(char::is_control) {
        return Err(match what {
            TextField::KeyFile => tr!("key file can't contain control characters"),
            TextField::CertificateFile => tr!("certificate file can't contain control characters"),
            TextField::RemoteCommand => tr!("remote command can't contain control characters"),
        }
        .into());
    }
    Ok(())
}

/// Validated SSH target of a saved session (the session editor shows the error next to the field).
/// The session's variables (SSH-103), or why they can't be used.
fn check_env(env: &[String]) -> Result<Vec<(&str, &str)>, String> {
    use myxterm_sessions::EnvProblem as P;
    myxterm_sessions::check_env(env).map_err(|p| match p {
        P::TooMany => tr!(
            "environment variables: at most {n}",
            n = myxterm_sessions::MAX_ENV
        ),
        P::Name(name) => tr!(
            "environment variables: `{name}` isn't NAME=value with a name of letters, digits and _",
            name = name
        ),
        P::Term => {
            tr!("environment variables: TERM is set with Terminal type on the Terminal page").into()
        }
        P::Twice(name) => tr!("environment variables: {name} is there twice", name = name),
        P::Value(name) => tr!(
            "environment variable {name}: the value is too long or has a control character",
            name = name
        ),
    })
}

pub fn from_entry(e: &Entry) -> Result<SshTarget, String> {
    seen_once(e)?;
    checked(e)
}

/// [`from_entry`] for the session editor, which shows and checks a target and connects to nothing.
pub(crate) fn checked(e: &Entry) -> Result<SshTarget, String> {
    let host = e.host.trim();
    if host.is_empty() {
        return Err(tr!("host is required").into());
    }
    if !valid_host(host) {
        return Err(tr!("invalid host `{host}`", host = host));
    }
    if let Some(u) = e.user.as_deref()
        && !valid_user(u)
    {
        return Err(tr!("invalid user name `{u}`", u = u));
    }
    if e.port == Some(0) {
        return Err(tr!("port must be 1–65535").into());
    }
    if let Some(j) = e.jump.as_deref() {
        for hop in j.split(',') {
            parse_destination(hop.trim()).map_err(|m| tr!("jump host: {m}", m = m))?;
        }
    }
    if let Some(i) = e.identity_file.as_deref() {
        clean_text(TextField::KeyFile, i, 1024)?;
    }
    if let Some(c) = e.ssh.certificate_file.as_deref() {
        clean_text(TextField::CertificateFile, c, 1024)?;
        if myxterm_tunnels::certificate_option(c).is_err() {
            return Err(tr!(
                "certificate file: the path can't be empty or contain a double quote or {variable}",
                variable = "${"
            ));
        }
    }
    if let Some(cmd) = e.ssh.remote_command.as_deref() {
        clean_text(TextField::RemoteCommand, cmd, 1024)?;
    }
    check_env(&e.ssh.env)?;
    e.ssh.validate_proxy()?;
    if let Some(v) = e.ssh.keepalive_secs
        && !(1..=3600).contains(&v)
    {
        return Err(tr!("keepalive must be 1–3600 seconds").into());
    }
    if let Some(v) = e.ssh.connect_timeout_secs
        && !(1..=3600).contains(&v)
    {
        return Err(tr!("connect timeout must be 1–3600 seconds").into());
    }
    let t = SshTarget {
        user: e.user.clone(),
        host: host.to_string(),
        port: e.port,
        jump: e
            .jump
            .as_deref()
            .map(|j| j.split(',').map(str::trim).collect::<Vec<_>>().join(",")),
        identity_file: e.identity_file.clone(),
        options: e.ssh.clone(),
        term: e
            .term_type()
            .map(|t| (t != myxterm_sessions::DEFAULT_TERM).then(|| t.to_string()))?,
        container: None,
        team: e.team.is_some(),
        files: None,
        apart: None,
        root: None,
    };
    if !t.is_builtin() {
        // ssh's own quoting differs between its versions, and newer ones fill in % and ${…} here.
        let odd = |v: &str| v.contains(['"', '\\', '%']) || v.contains("${");
        if let Some((name, _)) = check_env(&t.options.env)?.into_iter().find(|(_, v)| odd(v)) {
            return Err(tr!(
                "environment variable {name}: with the system OpenSSH the value can't contain a double quote, a backslash, % or {variable}; turn on the built-in SSH engine in Advanced SSH",
                name = name,
                variable = "${"
            ));
        }
        if t.has_proxy() && t.jump.is_some() {
            return Err(tr!(
                "system ssh can't combine a proxy with jump hosts (it would drop the proxy): turn on the built-in SSH engine in Advanced SSH, or remove the jump hosts"
            )
            .into());
        }
        if t.options
            .proxy
            .as_ref()
            .is_some_and(|p| p.username.is_some() || p.credential.is_some())
        {
            return Err(tr!(
                "proxy sign-in needs the built-in SSH engine: turn it on in Advanced SSH, or clear the proxy user and password"
            )
            .into());
        }
        t.proxy_option()?;
    } else if t
        .options
        .proxy
        .as_ref()
        .is_some_and(|p| p.username.is_some() && p.credential.is_none())
    {
        return Err(tr!(
            "the proxy user name needs a password: choose a credential for the proxy, or clear the user name"
        )
        .into());
    }
    Ok(t)
}

/// Characters mosh's `--ssh` value may hold. Mosh splits that value into words itself, so anything that could
/// change the split (spaces, quotes, backslashes) or mean something to a shell is refused rather than escaped.
fn mosh_word(w: &str) -> bool {
    !w.is_empty()
        && w.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | '~' | ':' | '+' | '@')
        })
}

/// The systems mosh's install hint tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Other,
}

impl Os {
    pub const HERE: Os = if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Other
    };
}

/// Install hint when `mosh` isn't found.
pub fn mosh_install_hint(os: Os) -> &'static str {
    match os {
        Os::Mac => tr!(
            "mosh isn't installed. Install it with Homebrew (brew install mosh) or MacPorts (sudo port install mosh)."
        ),
        Os::Windows => tr!(
            "mosh isn't available for Windows. Run it in a WSL distribution (sudo apt install mosh) from a WSL local shell session."
        ),
        Os::Other => tr!(
            "mosh isn't installed. Install it with your package manager (sudo apt install mosh, sudo dnf install mosh)."
        ),
    }
}

/// Mosh (PROTO-002): `mosh --ssh=<ssh -p N [-i key]> -- user@host`, one argv element per word. The `--ssh` value is
/// built only from validated fields (port number, key path in a strict character set), never from free text.
/// `mosh_dir` goes first on `PATH` so mosh finds its `mosh-client` even when the app was started with a minimal
/// `PATH` (Finder, desktop launchers); a UTF-8 locale is set when none is (mosh refuses to start without one).
pub fn mosh_command(
    e: &Entry,
    mosh: &std::path::Path,
    ssh_program: &str,
    path_var: Option<&str>,
    locale: &[(&str, Option<&str>)],
) -> Result<Command, String> {
    let t = checked(e)?;
    if t.jump.is_some() {
        return Err(
            tr!("mosh can't use jump hosts: its UDP traffic goes straight to the host").into(),
        );
    }
    if t.options.proxy.is_some() || !t.options.proxy_command.is_empty() {
        return Err(
            tr!("mosh can't use a proxy: its UDP traffic goes straight to the host").into(),
        );
    }
    let ssh = if mosh_word(ssh_program) {
        ssh_program
    } else {
        "ssh"
    };
    let mut words = vec![ssh.to_string()];
    if let Some(p) = t.port {
        words.extend(["-p".to_string(), p.to_string()]);
    }
    if let Some(i) = &t.identity_file {
        if !mosh_word(i) || i.starts_with('-') {
            return Err(tr!(
                "mosh: the key file path can only use letters, digits and / . - _ ~ (no spaces or quotes)"
            )
            .into());
        }
        words.extend(["-i".to_string(), i.clone()]);
    }
    // TEAM-001: mosh signs in with an ssh of its own, which reads the same config. One word each: mosh splits them.
    let clear = t.clear_forwards().map(str::to_string);
    words.extend((t.team_options().into_iter().chain(clear)).map(|o| format!("-o{o}")));
    let mut env = Vec::new();
    if let Some(dir) = mosh.parent().filter(|d| !d.as_os_str().is_empty()) {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let path = match path_var.filter(|p| !p.is_empty()) {
            Some(p) => format!("{}{sep}{p}", dir.display()),
            None => dir.display().to_string(),
        };
        env.push(("PATH".to_string(), path));
    }
    let utf8 = |v: &Option<&str>| {
        v.is_some_and(|v| {
            let v = v.to_ascii_lowercase();
            v.contains("utf-8") || v.contains("utf8")
        })
    };
    // POSIX precedence: LC_ALL, then LC_CTYPE, then LANG.
    let effective = locale
        .iter()
        .find(|(_, v)| v.is_some_and(|v| !v.is_empty()))
        .map(|(_, v)| *v);
    if !effective.is_some_and(|v| utf8(&v)) {
        let lang = if cfg!(target_os = "macos") {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        };
        env.push(("LC_ALL".to_string(), lang.to_string()));
    }
    // mosh-client tells the server the TERM of its own environment (TERM-126).
    if let Some(term) = &t.term {
        env.push(("TERM".to_string(), term.clone()));
    }
    Ok(Command {
        program: Some(mosh.to_string_lossy().into_owned()),
        args: vec![
            format!("--ssh={}", words.join(" ")),
            "--".into(),
            t.destination(),
        ],
        env,
        ..Default::default()
    })
}

/// The mosh tab of a saved session on this machine: the command and the identity label, or why it can't run.
pub fn mosh_session(e: &Entry) -> Result<(Command, String), String> {
    if let Some(why) = crate::edition::refusal(crate::edition::STORE, e) {
        return Err(why);
    }
    seen_once(e)?;
    let mosh = crate::platform::find_program("mosh")
        .ok_or_else(|| mosh_install_hint(Os::HERE).to_string())?;
    let path = std::env::var("PATH").ok();
    let vars = ["LC_ALL", "LC_CTYPE", "LANG"].map(|k| (k, std::env::var(k).ok()));
    let locale: Vec<(&str, Option<&str>)> = vars.iter().map(|(k, v)| (*k, v.as_deref())).collect();
    let cmd = mosh_command(
        e,
        &mosh,
        &crate::platform::ssh_program(),
        path.as_deref(),
        &locale,
    )?;
    Ok((cmd, mosh_label(e)?))
}

/// What the identity of a mosh tab of `e` says.
pub fn mosh_label(e: &Entry) -> Result<String, String> {
    Ok(from_entry(e)?.label())
}

/// The mosh command line for the editor preview (display only).
pub fn display_mosh(cmd: &Command) -> String {
    let mut out = String::from("mosh");
    for a in &cmd.args {
        out.push(' ');
        if a.contains(' ') {
            out.push('\'');
            out.push_str(a);
            out.push('\'');
        } else {
            out.push_str(a);
        }
    }
    out
}

/// The equivalent OpenSSH command line, for the editor preview and "Copy as ssh command" (display only: we never
/// run it through a shell). Arguments with spaces or quotes are single-quoted.
pub fn display_command(t: &SshTarget) -> String {
    let cmd = t.command();
    let mut words: Vec<&str> = Vec::new();
    let mut args = cmd.args.iter().peekable();
    while let Some(a) = args.next() {
        // The private ControlMaster plumbing is MyXterm's business, not part of the user's command line.
        // l10n: not-ui ssh option prefix
        if a == "-o" && args.peek().is_some_and(|v| v.starts_with("Control")) {
            args.next();
            continue;
        }
        words.push(a);
    }
    let mut out = String::from("ssh");
    for a in words {
        out.push(' ');
        if a.is_empty()
            || a.chars()
                .any(|c| c.is_whitespace() || "'\"$`\\;&|<>()*?!#~".contains(c))
        {
            out.push('\'');
            out.push_str(&a.replace('\'', r"'\''"));
            out.push('\'');
        } else {
            out.push_str(a);
        }
    }
    out
}

/// The local login name, OpenSSH's default user (`USER`, `USERNAME` on Windows, then `LOGNAME`).
pub fn local_user() -> Option<String> {
    ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|u| u.trim().to_string())
        .find(|u| valid_user(u))
}

/// The engine's switches for a session's legacy settings (#346).
pub fn legacy_algorithms(l: &myxterm_sessions::SshLegacy) -> myxterm_ssh::LegacyAlgorithms {
    myxterm_ssh::LegacyAlgorithms {
        rsa_sha1_user_sig: l.rsa_sha1_signatures,
        sha1_kex: l.sha1_kex,
        group1_kex: l.group1_kex,
        ssh_rsa_host_key: l.ssh_rsa_host_key,
        cbc_ciphers: l.cbc_ciphers,
        hmac_sha1: l.hmac_sha1,
    }
}

/// Options of a saved session the built-in engine can't honour (refused, never silently dropped).
pub fn builtin_unsupported(o: &SshOptions) -> Option<String> {
    (crate::edition::STORE && o.agent_forwarding)
        .then(|| crate::edition::see_more(crate::edition::agent_forwarding().into()))
}

/// `~/` → the home directory, for key paths typed in the editor.
pub(crate) fn expand_home(p: &str) -> std::path::PathBuf {
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(rest) => crate::platform::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| p.into()),
        None => p.into(),
    }
}

impl SshTarget {
    /// The built-in engine's proxy (SSH-010). The password is fetched from the vault only while connecting, on a
    /// blocking thread, under the credential's host scope for the proxy host.
    fn builtin_proxy(&self) -> Result<Option<myxterm_ssh::Proxy>, String> {
        let o = &self.options;
        o.validate_proxy()?;
        if !o.proxy_command.is_empty() {
            if crate::edition::STORE {
                return Err(crate::edition::see_more(
                    crate::edition::proxy_command().into(),
                ));
            }
            return Ok(Some(myxterm_ssh::Proxy::Command(o.proxy_command.clone())));
        }
        let Some(p) = &o.proxy else { return Ok(None) };
        if p.credential.is_none() && p.username.is_some() {
            return Err(tr!(
                "the proxy user name needs a password: choose a credential for the proxy, or clear the user name"
            )
            .into());
        }
        // A proxy credential's sign-in is attached by `ssh_tab::prepare` through the connection's broker, which
        // enforces the vault's gates (SSH_PROXIES_R1 B6). Without it the proxy gets no credentials (it then refuses
        // the connection; nothing is ever sent elsewhere).
        let auth = None;
        Ok(Some(myxterm_ssh::Proxy::Server(myxterm_ssh::ProxyServer {
            kind: match p.kind {
                ProxyKind::Socks5 => myxterm_ssh::ProxyKind::Socks5,
                ProxyKind::Http => myxterm_ssh::ProxyKind::Http,
            },
            host: p.host.clone(),
            port: p.port,
            auth,
        })))
    }

    /// The session's remote command, if it has one that isn't blank: it runs instead of the login shell (issue #292).
    pub fn remote_command(&self) -> Option<&str> {
        self.options
            .remote_command
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }

    pub fn is_builtin(&self) -> bool {
        self.options.engine() == myxterm_sessions::Engine::Builtin
    }

    /// What a terminal's shell on the built-in engine forwards of the SSH agent (SSH-017). [`Self::builtin`] leaves it out,
    /// because files, tunnels, runs, monitoring and AI agents start there as well: only `ssh_tab::shell_forwards` asks.
    pub(crate) fn agent_wish(&self, prod: bool) -> Option<myxterm_sshterm::agent_use::AgentWish> {
        use myxterm_sessions::{AgentKeys, AgentUse};
        use myxterm_ssh::agent_forward::{rules::Mode, serve::Keys};
        // In a container the shell is another one than the server's, which has the agent.
        if crate::edition::STORE || self.files.is_some() || self.container.is_some() {
            return None;
        }
        let f = self.options.agent_forward()?;
        Some(myxterm_sshterm::agent_use::AgentWish {
            mode: match f.how {
                AgentUse::Ask => Mode::Ask,
                AgentUse::Always => Mode::On,
            },
            keys: match f.keys {
                AgentKeys::SignedIn => Keys::SignedIn,
                AgentKeys::Only(k) => Keys::Only(k),
                AgentKeys::All => Keys::All,
            },
            prod,
        })
    }

    /// Before a terminal on the system's ssh starts: it hands the whole agent on without a word, so a session that wants
    /// to be asked, or chose its keys, doesn't start there, and no production session does: there every use is asked for,
    /// whatever the session says (review AGENT_FORWARDING_R2, R1). That holds for each connect, also for a session saved
    /// before it was PROD. With its switch off, forwarding is off by name: a `Host *` line in the ssh config is no
    /// decision about this host.
    pub(crate) fn system_agent(&self, prod: bool, cmd: &mut Command) -> Result<(), String> {
        if self.options.agent_needs_builtin() {
            return Err(tr!(
                safety,
                "This session asks before the server may use a key of your SSH agent, or forwards chosen keys only. The system's ssh can't do either, so nothing was connected. In the session's Advanced settings, turn on MyXterm's SSH engine, or turn agent forwarding off, or let it forward without asking."
            )
            .into());
        }
        if prod && self.options.agent_forwarding {
            return Err(tr!(
                safety,
                "This session is marked PROD and forwards your SSH agent. On PROD each use is asked for, and the system's ssh can't ask, so nothing was connected. In the session's Advanced settings, turn on MyXterm's SSH engine, or turn agent forwarding off."
            )
            .into());
        }
        if prod && !cmd.args.iter().any(|a| a == NO_AGENT) {
            // Before `--` and the destination; ssh takes the first value it is given.
            cmd.args
                .splice(0..0, ["-o".to_string(), NO_AGENT.to_string()]);
        }
        Ok(())
    }

    /// The agent for this target, whose name in `~/.ssh/config` is `alias`. The jump hosts are asked with it too.
    pub(crate) fn agent_for(
        &self,
        hop: &myxterm_sshterm::Hop,
        alias: &str,
    ) -> myxterm_ssh::AgentSource {
        crate::which_agent::of(&myxterm_sessions::ssh_config::Who {
            alias,
            port: hop.port,
            user: &hop.user,
            local_user: local_user().as_deref().unwrap_or_default(),
        })
    }

    /// The built-in engine's view of this target: explicit hops, keys and known_hosts. Of `~/.ssh/config` only
    /// `IdentityAgent` is used (issue #521).
    /// `default_user` stands in for a missing user name (the local login name, like OpenSSH).
    pub fn builtin(&self, default_user: Option<&str>) -> Result<myxterm_sshterm::Target, String> {
        if let Some(m) = builtin_unsupported(&self.options) {
            return Err(m);
        }
        let need_user = || {
            default_user
                .map(str::to_string)
                .ok_or(tr!("no user name: set Username in the session"))
        };
        let user = match &self.user {
            Some(u) => u.clone(),
            None => need_user()?,
        };
        let defaults = myxterm_ssh::default_identity_files();
        let mut hop = myxterm_sshterm::Hop::new(self.host.clone(), self.port.unwrap_or(22), user);
        if let Some(i) = &self.identity_file {
            hop.identity_files.push(expand_home(i));
        }
        if let Some(c) = &self.options.certificate_file {
            hop.certificate_files.push(expand_home(c));
        }
        crate::grants::used(&hop.identity_files);
        crate::grants::used(&hop.certificate_files);
        hop.default_identity_files = defaults.clone();
        // Portable mode: MyXterm's own data/ssh/known_hosts only, never the host computer's (APP-101, ADR-0010).
        let known = match myxterm_paths::known_hosts_override() {
            Some(own) => {
                if let Some(dir) = own.parent()
                    && myxterm_paths::ensure_writable().is_ok()
                {
                    // "Trust and save" appends to the file, whose folder must exist.
                    let _ = std::fs::create_dir_all(dir);
                }
                own
            }
            None => myxterm_ssh::default_known_hosts().ok_or(tr!(
                "no home directory, so there is no known_hosts file to verify host keys"
            ))?,
        };
        let mut t = myxterm_sshterm::Target::new(hop, vec![known]);
        if let Some(j) = &self.jump {
            for spec in j.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let (u, h, p) =
                    parse_destination(spec).map_err(|m| tr!("jump host: {m}", m = m))?;
                let u = match u {
                    Some(u) => u,
                    None => need_user()?,
                };
                let mut jh = myxterm_sshterm::Hop::new(h, p.unwrap_or(22), u);
                jh.default_identity_files = defaults.clone();
                t.jumps.push(jh);
            }
        }
        t.agent = self.agent_for(&t.hop, &self.host);
        t.proxy = self.builtin_proxy()?;
        let secs = |v: Option<u32>| v.map(|s| std::time::Duration::from_secs(u64::from(s)));
        t.x11 = match self.options.x11_mode() {
            // The user's X server listens outside the sandbox; the pane says so (`edition::left_out`).
            _ if crate::edition::STORE => None,
            X11Forward::Off => None,
            X11Forward::Untrusted => Some(myxterm_ssh::X11Mode::Untrusted),
            X11Forward::Trusted => Some(myxterm_ssh::X11Mode::Trusted),
        };
        t.keepalive = secs(self.options.keepalive_secs);
        t.timeout = secs(self.options.connect_timeout_secs);
        // Issue #292: runs on the PTY instead of the login shell, as with `ssh -t` (already checked by `clean_text`).
        t.command = self.run();
        // #346: the target hop only (`Target::connect_config`).
        t.legacy = self.legacy();
        // Issue #335: set by the workspace only on the tab that owns the session's forwards.
        t.forwards = self.forward_rules();
        if let Some(term) = &self.term {
            t.term = term.clone();
        }
        t.env = (check_env(&self.options.env)?.into_iter())
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
            .collect();
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tab menu Disconnect (TAB_MENU_R2 M1): panes to one destination share one master key; a different user or
    /// port is another master; the exit command is structured and names the same socket.
    #[test]
    fn control_master_key_and_exit_command() {
        let a = parse("ops@db1:2222").unwrap();
        let b = parse("ops@db1:2222").unwrap();
        let c = parse("root@db1:2222").unwrap();
        if a.is_builtin() || control_dir().is_none() {
            assert_eq!(a.control_key(), None);
            assert_eq!(a.control_exit_args(), None);
            return;
        }
        assert_eq!(a.control_key(), b.control_key());
        assert_ne!(a.control_key(), c.control_key());
        let args = a.control_exit_args().unwrap();
        assert!(args.iter().any(|x| x.starts_with("ControlPath=")));
        let n = args.len();
        assert_eq!(&args[n - 4..n - 1], ["-O", "exit", "--"]);
        assert!(args[n - 1].ends_with("db1"));
    }

    /// An unknown option on the command line ends ssh, and an older one can't be told to fork by its config.
    #[test]
    fn fork_after_authentication_is_known_since_openssh_8_7() {
        for (text, knows) in [
            ("OpenSSH_10.3p1, LibreSSL 3.3.6", true),
            ("OpenSSH_9.6p1 Ubuntu-3ubuntu13.5, OpenSSL 3.0.13", true),
            ("OpenSSH_8.7p1, OpenSSL 3.0.7", true),
            ("OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2", true),
            ("OpenSSH_8.6p1, LibreSSL 2.8.3", false),
            ("OpenSSH_7.4p1, OpenSSL 1.0.2k-fips", false),
            ("Sun_SSH_1.1.5", false),
            ("", false),
        ] {
            assert_eq!(knows_no_fork(text), knows, "{text}");
        }
    }

    /// SFTP-110: files only is the same way to the same host, with nothing a terminal would do there.
    /// SSH-017, review M8, M9 and S9.
    #[test]
    fn only_a_shell_forwards_the_agent() {
        use myxterm_sessions::AgentUse;
        use myxterm_ssh::agent_forward::{rules::Mode, serve::Keys};
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(myxterm_sessions::Engine::System);
        let on = |e: &Entry| {
            let t = from_entry(e).unwrap();
            let args = |prod| {
                let mut cmd = t.command();
                t.system_agent(prod, &mut cmd).map(|()| {
                    let end = cmd.args.iter().position(|a| a == "--").unwrap();
                    let set = |a: &&String| a.starts_with("ForwardAgent=");
                    cmd.args[..end].iter().find(set).cloned()
                })
            };
            (args(false), args(true))
        };
        let some = |s: &str| Ok(Some(s.to_string()));
        assert_eq!(on(&e), (Ok(None), some("ForwardAgent=no")));
        // A session of an earlier version goes on as it did.
        e.ssh.agent_forwarding = true;
        for how in [None, Some(AgentUse::Always)] {
            e.ssh.agent_forwarding_use = how;
            let (plain, prod) = on(&e);
            assert_eq!(plain, some("ForwardAgent=yes"));
            assert!(prod.is_err_and(|e| e.contains("marked PROD")), "{how:?}");
        }
        for careful in [
            |e: &mut Entry| e.ssh.agent_forwarding_use = Some(AgentUse::Ask),
            |e: &mut Entry| e.ssh.agent_forwarding_keys = vec!["SHA256:a".into()],
        ] {
            let mut e = e.clone();
            careful(&mut e);
            let (plain, prod) = on(&e);
            assert!(plain.is_err() && prod.is_err());
            let args = from_entry(&e).unwrap().command().args;
            assert!(args.iter().any(|a| a == NO_AGENT));
            assert!(!args.iter().any(|a| a == "ForwardAgent=yes"));
        }

        // The built-in engine: the wish is there for a shell, and no way to a connection carries it along.
        let mut t = from_entry(&e).unwrap();
        if crate::edition::STORE {
            assert_eq!(t.agent_wish(false), None);
            return;
        }
        let wish = t.agent_wish(true).expect("on");
        assert_eq!((wish.mode, wish.keys), (Mode::On, Keys::SignedIn));
        assert!(wish.prod);
        assert_eq!(t.builtin(Some("me")).unwrap().agent_forward, None);
        assert_eq!(t.for_files().agent_wish(false), None);
        t.options.agent_forwarding_use = None;
        assert_eq!(t.agent_wish(false).unwrap().mode, Mode::Ask);
        let set = concat!(".agent_", "forward = ");
        let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut found = Vec::new();
        while let Some(d) = dirs.pop() {
            for f in std::fs::read_dir(d).expect("src") {
                let f = f.expect("entry").path();
                if f.is_dir() {
                    dirs.push(f);
                } else if f.extension().is_some_and(|x| x == "rs") {
                    let n = std::fs::read_to_string(&f)
                        .expect("read")
                        .matches(set)
                        .count();
                    found.extend(std::iter::repeat_n(f.clone(), n));
                }
            }
        }
        assert!(
            matches!(&found[..], [f] if f.ends_with("ssh_tab.rs")),
            "{found:?}"
        );
    }

    #[test]
    fn for_files_keeps_the_way_and_drops_the_terminal() {
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.jump = Some("gw.example".into());
        e.ssh.engine = Some(myxterm_sessions::Engine::System);
        e.ssh.remote_command = Some("reboot".into());
        e.ssh.agent_forwarding = true;
        e.ssh.x11 = true;
        e.ssh.forwards = myxterm_sessions::parse_forward_lines("L 8080 localhost:80").unwrap();
        let t = from_entry(&e).unwrap();
        let f = t.for_files();
        assert_eq!(
            (&f.host, &f.user, f.port, &f.jump),
            (&t.host, &t.user, t.port, &t.jump)
        );
        assert!(f.options.remote_command.is_none() && f.options.forwards.is_empty());
        assert!(!f.options.agent_forwarding && !f.options.x11);
        assert!(t.files.is_none() && f.files.is_some());
        assert_ne!(f.files, t.for_files().files, "a connection of its own");

        // A reconnect stays without a terminal, on another socket, whatever the session says.
        let mut again = from_entry(&e).unwrap();
        again.stay_in(&f);
        assert!(again.files.is_some() && again.files != f.files);
        assert!(again.options.remote_command.is_none());
        let mut terminal = f.clone();
        terminal.stay_in(&t);
        if f.is_builtin() || control_dir().is_none() {
            assert_eq!(f.can_carry_files().is_ok(), f.is_builtin());
            return;
        }
        assert!(f.can_carry_files().is_ok());
        let args = f.command().args;
        let has = |a: &str| args.iter().any(|x| x == a);
        for a in [
            "-N",
            "-T",
            "RemoteCommand=none",
            "RequestTTY=no",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "GSSAPIDelegateCredentials=no",
            "Tunnel=no",
            "PermitLocalCommand=no",
            "ControlMaster=yes",
            "ControlPersist=no",
        ] {
            assert!(has(a), "{a}: {args:?}");
        }
        // For the client of the files and for `-O` too; and only where ssh knows the option, or it wouldn't start.
        let knows = ssh_can_fork_by_config();
        let client = f.files_remote().expect("a client").options;
        let exit = f.control_exit_args().expect("a socket");
        for a in [&args, &client, &exit] {
            assert_eq!(a.iter().any(|x| x == NO_FORK), knows, "{a:?}");
        }
        assert!(!t.command().args.iter().any(|x| x == NO_FORK));
        assert!(
            !args
                .iter()
                .any(|a| a.contains("reboot") || a.contains("localhost:80"))
        );
        assert_ne!(f.control_key(), t.control_key());
        let path = |t: &SshTarget| {
            let args = t.command().args;
            args.into_iter().find(|a| a.starts_with("ControlPath="))
        };
        assert_ne!(path(&f), path(&t));
        assert_ne!(path(&f), path(&again));
    }

    /// F-SEC-5: a planted symlink is refused without changing the mode of what it points to; a new directory is 0700;
    /// our own loose directory is tightened.
    #[cfg(unix)]
    #[test]
    fn control_dir_never_chmods_through_a_planted_link() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = std::env::temp_dir().join(format!("myxterm-fsec5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        struct Clean(std::path::PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let t = Clean(root);
        let t = &t.0;
        let uid = std::fs::metadata(t).unwrap().uid();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().mode() & 0o777;

        let victim = t.join("shared-project");
        std::fs::create_dir(&victim).unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let planted = t.join("myxterm-cm-planted");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        assert!(!private_dir(&planted, uid));
        assert_eq!(mode(&victim), 0o755, "the link's target keeps its mode");

        let file = t.join("myxterm-cm-file");
        std::fs::write(&file, b"").unwrap();
        assert!(!private_dir(&file, uid));
        assert!(!private_dir(&t.join("other-user"), uid + 1));

        let fresh = t.join("a").join("cm");
        assert!(private_dir(&fresh, uid));
        assert_eq!(mode(&fresh), 0o700);

        let loose = t.join("loose");
        std::fs::create_dir(&loose).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&loose, uid));
        assert_eq!(mode(&loose), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn control_dir_falls_back_until_the_socket_path_fits() {
        use std::path::PathBuf;
        let long_home = PathBuf::from(format!(
            "/Users/{}/Library/Caches/MyXterm/cm",
            "x".repeat(40)
        ));
        let mac_tmp =
            PathBuf::from("/var/folders/dj/ybsxrlz11897s1pd_61xtfpc0000gn/T/myxterm-cm-501");
        let tmp = PathBuf::from("/tmp/myxterm-cm-501");
        assert_eq!(
            pick_control_dir([long_home.clone(), mac_tmp.clone(), tmp.clone()]),
            Some(tmp),
            "a long home and the macOS $TMPDIR both overflow; /tmp is used"
        );
        let short = PathBuf::from("/Users/ana/Library/Caches/MyXterm/cm");
        assert_eq!(
            pick_control_dir([short.clone(), mac_tmp.clone()]),
            Some(short)
        );
        assert_eq!(
            pick_control_dir([long_home, mac_tmp]),
            None,
            "no candidate fits: multiplexing off"
        );
    }

    #[cfg(unix)]
    #[test]
    fn control_dir_reserves_openssh_temporary_suffix() {
        use std::path::PathBuf;
        // A 50-byte directory passes the old final-name check, but ssh's temporary socket is 108 bytes.
        let long = PathBuf::from(format!("/{}", "x".repeat(49)));
        let fallback = PathBuf::from("/tmp/myxterm-cm-1000");
        assert_eq!(
            pick_control_dir([long.clone(), fallback.clone()]),
            Some(fallback),
            "reserve the dot and 16 random characters OpenSSH appends before binding"
        );
        assert_eq!(
            pick_control_dir([long]),
            None,
            "no safe candidate: sharing off"
        );
    }

    #[cfg(unix)]
    #[test]
    fn control_dir_checks_temporary_socket_byte_boundaries() {
        use std::path::PathBuf;
        // 45 directory bytes + slash + 40-byte name + dot + 16 random bytes = 103; NUL needs byte 104.
        let fits = PathBuf::from(format!("/{}", "x".repeat(44)));
        let full = PathBuf::from(format!("/{}", "x".repeat(45)));
        assert_eq!(pick_control_dir([fits.clone()]), Some(fits));
        assert_eq!(pick_control_dir([full]), None);

        let utf8_fits = PathBuf::from(format!("/{}", "界".repeat(14)));
        let utf8_full = PathBuf::from(format!("/{}", "界".repeat(15)));
        assert_eq!(pick_control_dir([utf8_fits.clone()]), Some(utf8_fits));
        assert_eq!(
            pick_control_dir([utf8_full]),
            None,
            "count bytes, not characters"
        );
    }

    #[cfg(unix)]
    #[test]
    fn control_socket_temporary_name_binds_in_selected_directory() {
        use std::os::unix::{fs::DirBuilderExt, net::UnixListener};
        use std::path::PathBuf;
        let root = PathBuf::from(format!("/tmp/myxterm-cm-test-{}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Clean(root);
        let long = root.0.join("x".repeat(49 - root.0.as_os_str().len()));
        std::fs::create_dir(&long).unwrap();
        let dir = pick_control_dir([long, root.0.clone()]).unwrap();
        // Same lengths as OpenSSH's <40-byte hash>.<16 random characters>, with synthetic contents only.
        let path = dir.join(format!("{}.0123456789ABCDEF", "0".repeat(40)));
        let listener =
            UnixListener::bind(&path).expect("the selected temporary socket path must fit");
        drop(listener);
    }

    /// Issue #335: a tab's forwards reach both engines: structured -L/-R/-D (never ending the terminal on a failed
    /// bind) with a master of its own that ends with the tab; built-in rules with labels. The Files arguments never
    /// carry them.
    #[test]
    fn forwards_reach_both_engines_and_never_the_files_connection() {
        let mut t = parse("ssh ops@gw.lab").expect("ok");
        let plain = t.control_key();
        t.options.forwards = myxterm_sessions::parse_forward_lines(
            "L 8080 db.internal:5432\nD 1080\nR 0.0.0.0:9000 localhost:3000",
        )
        .unwrap();
        let cmd = t.command();
        let end = cmd.args.iter().position(|a| a == "--").unwrap();
        let a = &cmd.args[..end];
        let pair = |flag: &str, v: &str| a.windows(2).any(|w| w[0] == flag && w[1] == v);
        assert!(pair("-L", "127.0.0.1:8080:db.internal:5432"), "{a:?}");
        assert!(pair("-D", "127.0.0.1:1080"), "{a:?}");
        assert!(pair("-R", "0.0.0.0:9000:localhost:3000"), "{a:?}");
        assert!(pair("-o", "ExitOnForwardFailure=no"), "{a:?}");
        if control_dir().is_some() && !t.is_builtin() {
            assert!(pair("-o", "ControlPersist=no"), "{a:?}");
            assert_ne!(plain, t.control_key(), "a master of its own");
        }
        if let Some(r) = t.files_remote() {
            assert!(
                !r.options
                    .iter()
                    .any(|o| o == "-L" || o == "-D" || o == "-R"),
                "{:?}",
                r.options
            );
        }
        let rules = t.forward_rules();
        assert_eq!(rules.len(), 3);
        assert!(rules[2].network() && !rules[0].network());
        assert_eq!(rules[0].label, "L 8080 → db.internal:5432");
        assert_eq!(t.builtin(Some("me")).unwrap().forwards, rules);
        // No forwards, no arguments.
        let d = parse("ssh ops@gw.lab").expect("ok");
        assert!(
            !d.command()
                .args
                .iter()
                .any(|x| x == "ExitOnForwardFailure=no")
        );
    }

    /// #346: legacy switches reach both engines. Built-in: the target hop only. System OpenSSH: structured
    /// `-o KexAlgorithms=+…` arguments before `--` (command-line options apply to the destination, not to `-J` hops),
    /// and a master of its own so a modern tab never rides a legacy connection.
    #[test]
    fn legacy_algorithms_reach_both_engines_as_structured_options() {
        let mut t = parse("ssh -J ops@bastion admin@old-switch.lab").expect("ok");
        let plain_key = t.control_key();
        t.options.legacy.sha1_kex = true;
        t.options.legacy.hmac_sha1 = true;
        let b = t.builtin(Some("me")).expect("builtin");
        assert!(b.legacy.sha1_kex && b.legacy.hmac_sha1 && !b.legacy.cbc_ciphers);
        let c = b.connect_config();
        assert!(c.target.legacy.sha1_kex);
        assert!(c.jumps.iter().all(|j| !j.legacy.any()), "never a jump host");

        let cmd = t.command();
        let end = cmd.args.iter().position(|a| a == "--").unwrap();
        let before = &cmd.args[..end];
        for want in [
            "KexAlgorithms=+diffie-hellman-group14-sha1,diffie-hellman-group-exchange-sha1",
            "MACs=+hmac-sha1-etm@openssh.com,hmac-sha1",
        ] {
            let at = before
                .iter()
                .position(|a| a == want)
                .unwrap_or_else(|| panic!("{want}: {before:?}"));
            assert_eq!(before[at - 1], "-o");
        }
        assert!(
            !before
                .iter()
                .any(|a| a.starts_with("Ciphers=") || a.starts_with("HostKeyAlgorithms="))
        );
        // The Files panel uses the same options (it may open the connection itself).
        if let Some(r) = t.files_remote() {
            assert!(r.options.iter().any(|a| a.starts_with("KexAlgorithms=+")));
        }
        // A different master than the same destination without legacy algorithms.
        if let (Some(a), Some(b)) = (plain_key, t.control_key()) {
            assert_ne!(a, b);
            assert!(!b.contains("%C"), "{b}");
        }
        // Nothing legacy by default.
        let d = parse("ssh admin@old-switch.lab").expect("ok");
        assert!(!d.command().args.iter().any(|a| a.contains("=+")));
        assert!(!d.builtin(Some("me")).unwrap().legacy.any());
    }

    #[test]
    fn builtin_target_maps_hops_keys_and_options() {
        let mut t =
            parse("ssh -p 2222 -J ops@bastion:2200,gw -i ~/keys/id_lab root@db.lab").expect("ok");
        t.options.keepalive_secs = Some(20);
        t.options.connect_timeout_secs = Some(5);
        t.options.certificate_file = Some("~/keys/id lab%1-cert.pub".into());
        assert!(
            t.shared_options()
                .contains(&"CertificateFile=\"~/keys/id lab%%1-cert.pub\"".to_string())
        );
        let b = t.builtin(Some("me")).expect("builtin");
        let cert = &b.hop.certificate_files[0];
        assert!(cert.is_absolute() && cert.ends_with("keys/id lab%1-cert.pub"));
        assert!(b.jumps.iter().all(|j| j.certificate_files.is_empty()));
        assert_eq!(b.hop.label(), "root@db.lab:2222");
        assert_eq!(b.jumps.len(), 2);
        assert_eq!(b.jumps[0].label(), "ops@bastion:2200");
        assert_eq!(
            b.jumps[1].label(),
            "me@gw",
            "a jump without a user gets the local user"
        );
        let first = &b.hop.identity_files[0];
        assert!(
            first.ends_with("keys/id_lab") && !first.starts_with("~"),
            "{first:?}"
        );
        assert_eq!(b.keepalive, Some(std::time::Duration::from_secs(20)));
        assert_eq!(b.timeout, Some(std::time::Duration::from_secs(5)));
        assert!(b.known_hosts[0].ends_with("known_hosts"));

        let mut no_user = parse("db.lab").expect("ok");
        assert_eq!(no_user.builtin(Some("me")).unwrap().hop.user, "me");
        assert!(no_user.builtin(None).is_err());
        // Issue #292: the built-in engine runs a remote command on the PTY, as `ssh -t` does.
        no_user.options.remote_command = Some("sudo -i".into());
        assert_eq!(
            no_user.builtin(Some("me")).unwrap().command.as_deref(),
            Some("sudo -i")
        );
        // Sent verbatim: quotes, separators, substitutions, `%` and non-ASCII are the remote shell's business.
        let odd = r#"echo 'a "b"'; printf %s $(date +%F) ≠ ü"#;
        no_user.options.remote_command = Some(odd.into());
        assert_eq!(
            no_user.builtin(Some("me")).unwrap().command.as_deref(),
            Some(odd)
        );
        // A blank command is no command: the login shell, not a failed connection.
        no_user.options.remote_command = Some("   ".into());
        assert_eq!(no_user.builtin(Some("me")).unwrap().command, None);
        no_user.options.agent_forwarding = true;
        let built = no_user.builtin(Some("me"));
        if crate::edition::STORE {
            let e = built.unwrap_err();
            assert!(e.contains(crate::edition::agent_forwarding()), "{e}");
        } else {
            assert_eq!(built.unwrap().agent_forward, None);
        }
        // X11 is supported by the built-in engine now (SSH-018).
        let mut x = parse("db.lab").expect("ok");
        x.options.x11 = true;
        // The App Store edition reaches no X server, so it never asks the host for X11.
        let here = |m| (!crate::edition::STORE).then_some(m);
        assert_eq!(
            x.builtin(Some("me")).unwrap().x11,
            here(myxterm_ssh::X11Mode::Untrusted)
        );
        x.options.x11_trusted = true;
        assert_eq!(
            x.builtin(Some("me")).unwrap().x11,
            here(myxterm_ssh::X11Mode::Trusted)
        );
    }

    #[test]
    fn simple_forms() {
        let t = parse("admin@10.0.0.1").expect("ok");
        assert_eq!(
            (t.user.as_deref(), t.host.as_str(), t.port),
            (Some("admin"), "10.0.0.1", None)
        );
        assert_eq!(parse("fw-edge-01").expect("ok").host, "fw-edge-01");
        assert_eq!(
            parse("root@server.example:2222").expect("ok").port,
            Some(2222)
        );
        assert_eq!(
            parse("ssh://admin@server.example:2222/")
                .expect("ok")
                .label(),
            "admin@server.example:2222"
        );
        assert_eq!(
            parse("admin@[2001:db8::1]:22").expect("ok").host,
            "2001:db8::1"
        );
        assert_eq!(parse("2001:db8::1").expect("ok").host, "2001:db8::1");
    }

    #[test]
    fn ssh_command_lines() {
        let t = parse("ssh -p 2222 root@server.example").expect("ok");
        assert_eq!((t.user.as_deref(), t.port), (Some("root"), Some(2222)));
        let t = parse("ssh -l admin -J jump@bastion:2206 target").expect("ok");
        assert_eq!(
            (t.user.as_deref(), t.jump.as_deref(), t.host.as_str()),
            (Some("admin"), Some("jump@bastion:2206"), "target")
        );
    }

    #[test]
    fn dangerous_or_unsupported_input_is_refused() {
        assert!(parse("ssh -o ProxyCommand=evil host").is_err());
        assert!(parse("ssh host rm -rf /").is_err());
        assert!(parse("-oProxyCommand=x").is_err());
        assert!(parse("user@-host").is_err());
        assert!(parse("us er@host").is_err());
        assert!(parse("host;reboot").is_err());
        assert!(parse("").is_err());
    }

    /// REG-190 (BUG-132, issue #261): user names with `@` (e-mail style, bastion/PAM `admin@target`) work in quick
    /// connect, `-l`, `ssh://` and saved sessions; the destination is split at the last `@`, as OpenSSH splits it,
    /// and the system ssh gets it as one argv element after `--`. Hostile names are still refused.
    #[test]
    fn user_names_with_an_at_sign_are_accepted() {
        for (input, user, host, port) in [
            ("a@b.com@host", "a@b.com", "host", None),
            ("a@b.com@host:2222", "a@b.com", "host", Some(2222)),
            (
                "ssh -p 2200 a@b.com@10.0.0.5",
                "a@b.com",
                "10.0.0.5",
                Some(2200),
            ),
            (
                "ssh -l admin@target bastion",
                "admin@target",
                "bastion",
                None,
            ),
            ("ssh://a@b.com@host:2222/", "a@b.com", "host", Some(2222)),
            (
                "a@b.com@[2001:db8::1]:22",
                "a@b.com",
                "2001:db8::1",
                Some(22),
            ),
            (
                "CORP\\ann@corp.example@gw",
                "CORP\\ann@corp.example",
                "gw",
                None,
            ),
        ] {
            let t = parse(input).unwrap_or_else(|e| panic!("{input}: {e}"));
            assert_eq!(t.user.as_deref(), Some(user), "{input}");
            assert_eq!(t.host, host, "{input}");
            assert_eq!(t.port, port, "{input}");
            assert_eq!(t.label().rsplit_once('@').map(|(u, _)| u), Some(user));
            let c = t.command();
            let n = c.args.len();
            assert_eq!(c.args[n - 2], "--", "{input}");
            assert_eq!(c.args[n - 1], format!("{user}@{host}"), "{input}");
        }
        let e = myxterm_sessions::entry("gw", "gw.example", Some("ann@corp.example"), Some(22));
        let t = from_entry(&e).expect("a saved session with an @ user name");
        assert_eq!(t.user.as_deref(), Some("ann@corp.example"));
        for bad in [
            "@host",
            "-oProxyCommand=x@host",
            "-a@b@host",
            "a;b@c@host",
            "a$(id)@b@host",
            "a`id`@host",
            "a'b@host",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for bad in ["a b@c", "a\tb@c", "a\u{7f}@c", "\u{0}", "a\nb@c"] {
            assert!(!valid_user(bad), "{bad:?}");
        }
        assert!(valid_user(&"a".repeat(255)));
        assert!(!valid_user(&"a".repeat(256)));
    }

    #[test]
    fn saved_session_options_become_structured_args() {
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), Some(2222));
        e.jump = Some("j1@bastion.example, j2@inner.example:2206".into());
        e.ssh.compression = true;
        e.ssh.keepalive_secs = Some(30);
        e.ssh.remote_command = Some("sudo -i".into());
        let t = from_entry(&e).expect("valid");
        assert_eq!(
            t.jump.as_deref(),
            Some("j1@bastion.example,j2@inner.example:2206")
        );
        let c = t.command();
        let n = c.args.len();
        assert_eq!(&c.args[n - 2..], ["--", "ops@db.example"]);
        for kv in [
            "Compression=yes",
            "ServerAliveInterval=30",
            "RemoteCommand=sudo -i",
            "RequestTTY=yes",
        ] {
            assert!(
                c.args.windows(2).any(|w| w[0] == "-o" && w[1] == kv),
                "{kv}"
            );
        }
        let shown = display_command(&t);
        assert!(shown.starts_with("ssh "), "{shown}");
        assert!(shown.contains("'RemoteCommand=sudo -i'"), "{shown}");
        assert!(!shown.contains("Control"), "{shown}");
        // The Files panel never inherits a remote command.
        assert!(
            !t.files_remote()
                .map(|r| r.options.join(" "))
                .unwrap_or_default()
                .contains("RemoteCommand")
        );
    }

    fn proxy(kind: myxterm_sessions::ProxyKind) -> myxterm_sessions::Proxy {
        myxterm_sessions::Proxy {
            kind,
            host: "proxy.corp".into(),
            port: 1080,
            username: None,
            credential: None,
        }
    }

    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the arguments of the system's ssh, which this edition never starts"
    )]
    fn system_engine_proxy_is_one_proxycommand_of_safe_words() {
        use myxterm_sessions::{Engine, ProxyKind};
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(Engine::System);
        e.ssh.proxy = Some(proxy(ProxyKind::Socks5));
        let t = from_entry(&e).expect("valid");
        let v = t.proxy_option().unwrap().unwrap();
        let exe = quote_program(&std::env::current_exe().unwrap()).unwrap();
        assert_eq!(
            v,
            format!("{exe} --proxy-connect socks5 proxy.corp 1080 %h %p")
        );
        let c = t.command();
        assert!(
            c.args
                .windows(2)
                .any(|w| w[0] == "-o" && w[1] == format!("ProxyCommand={v}")),
            "{:?}",
            c.args
        );
        // The Files panel takes the same route (never a direct connection behind the proxy's back).
        if let Some(r) = t.files_remote() {
            assert!(
                r.options.iter().any(|o| o.starts_with("ProxyCommand=")),
                "{:?}",
                r.options
            );
        }
        let mut h = e.clone();
        h.ssh.proxy = Some(proxy(ProxyKind::Http));
        assert!(
            from_entry(&h)
                .unwrap()
                .proxy_option()
                .unwrap()
                .unwrap()
                .contains(" --proxy-connect http ")
        );

        // Proxy sign-in is the built-in engine's: refused here with a reason, never silently dropped.
        e.ssh.proxy.as_mut().unwrap().username = Some("ana".into());
        let err = from_entry(&e).unwrap_err();
        assert!(err.contains("built-in SSH engine"), "{err}");
        // Hostile proxy hosts never reach the command line.
        for bad in ["$(touch x)", "a;b", "a b", "-oX", "h%h", "`id`"] {
            e.ssh.proxy = Some(myxterm_sessions::Proxy {
                host: bad.into(),
                ..proxy(ProxyKind::Socks5)
            });
            assert!(from_entry(&e).is_err(), "{bad}");
        }
        // Mosh's UDP would bypass the proxy.
        e.ssh.proxy = Some(proxy(ProxyKind::Socks5));
        assert!(mosh_command(&e, std::path::Path::new("/usr/bin/mosh"), "ssh", None, &[]).is_err());
    }

    #[test]
    fn editor_argv_line_round_trips() {
        let argv: Vec<String> = [
            "aws",
            "ssm",
            "start-session",
            "--target",
            "%h",
            "two words",
            "it's",
            "say \"hi\"",
            "",
            r"C:\Program Files\x.exe",
            "$(id);`x`",
        ]
        .map(String::from)
        .to_vec();
        let line = join_args(&argv);
        assert_eq!(split_args(&line).unwrap(), argv, "{line}");
        assert_eq!(
            split_args(r#"  nc  "a b"'c'  %h "#).unwrap(),
            ["nc", "a bc", "%h"].map(String::from).to_vec()
        );
        assert!(split_args("nc 'open").is_err());
        assert!(split_args("   ").unwrap().is_empty());
    }

    /// REG-033 / R1 B5 on the system engine: user text reaches OpenSSH's `$SHELL -c` only as hex. The words after
    /// the quoted executable are `--proxy-exec`, `[0-9a-f]+`, `%h`, `%p`; the helper's decoding gives back every
    /// hostile argument literally, with `%r` filled in from the session (backslash kept). The run under sh, bash,
    /// zsh, dash, ksh, csh and tcsh is crates/ssh/tests/proxy.rs `proxy_exec_argv_survives_every_shell`.
    #[test]
    fn hostile_proxy_command_arguments_reach_the_program_literally() {
        use myxterm_sessions::Engine;
        let hostile = [
            "two words",
            "; touch x",
            "$(touch x)",
            "`touch x`",
            "' ; touch x; '",
            "a!b x!#:1y !!",
            r"C:\path \back",
            "%h:%p %r 100%%",
        ];
        let mut e = myxterm_sessions::entry("db", "db.example", Some(r"CORP\ops"), None);
        e.ssh.engine = Some(Engine::System);
        e.ssh.proxy_command = std::iter::once("/usr/bin/prog")
            .chain(hostile)
            .map(String::from)
            .collect();
        // Windows: a proxy command with the system engine is refused before anything runs (the built-in engine
        // takes it there); the argv checks below are the Unix path.
        if cfg!(windows) {
            let why = from_entry(&e).expect_err("refused on Windows");
            assert!(why.contains("isn't supported on Windows yet"), "{why}");
            return;
        }
        let t = from_entry(&e).expect("valid");
        let v = t.proxy_option().unwrap().unwrap();
        let exe = quote_program(&std::env::current_exe().unwrap()).unwrap();
        let rest = v
            .strip_prefix(&format!("{exe} "))
            .expect("starts with the helper");
        let words: Vec<&str> = rest.split(' ').collect();
        assert_eq!(words.len(), 4, "{rest}");
        assert_eq!((words[0], words[2], words[3]), ("--proxy-exec", "%h", "%p"));
        assert!(words[1].chars().all(|c| c.is_ascii_hexdigit()), "{rest}");
        let argv =
            myxterm_ssh::proxy::exec_argv(&[words[1].into(), "db.example".into(), "22".into()])
                .unwrap();
        let mut want = vec!["/usr/bin/prog".to_string()];
        want.extend(hostile[..7].iter().map(|s| s.to_string()));
        want.push(r"db.example:22 CORP\ops 100%".into());
        assert_eq!(argv, want);
        // Backslashes and Windows no longer need the built-in engine.
        assert!(!v.contains('\\'));
    }

    /// Runs `ssh -G` (no connection) with the arguments MyXterm builds and returns the effective config, or `None`
    /// where no ssh client is installed.
    fn ssh_g(args: &[String]) -> Option<String> {
        ssh_g_with("/dev/null", args)
    }

    /// [`ssh_g`] for a person whose ssh config is `config`.
    fn ssh_g_with(config: &str, args: &[String]) -> Option<String> {
        let ssh = [
            "/usr/bin/ssh",
            "/opt/homebrew/bin/ssh",
            "/usr/local/bin/ssh",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())?;
        let out = std::process::Command::new(ssh)
            .args(["-G", "-F", config])
            .args(args)
            .output()
            .ok()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// SFTP-110, review R1 S2: what the person's ssh config says about every host neither gives a files-only connection
    /// more than its files nor lets ssh outlive its tab, and an `IgnoreUnknown` in it still counts.
    #[test]
    #[cfg_attr(
        any(windows, feature = "mac-app-store"),
        ignore = "the system's ssh, which carries no files-only connection here"
    )]
    fn the_ssh_config_changes_nothing_on_a_files_only_connection() {
        if !ssh_can_fork_by_config() {
            eprintln!("SKIPPED, nothing was tested: no OpenSSH 8.7 or later on this machine");
            return;
        }
        let dir = tempfile::tempdir().expect("a folder");
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            "IgnoreUnknown NotAnOption\nHost *\n NotAnOption yes\n ForkAfterAuthentication yes\n Tunnel yes\n \
             PermitLocalCommand yes\n LocalCommand echo hi\n RemoteCommand reboot\n RequestTTY force\n \
             LocalForward 8080 localhost:80\n ForwardAgent yes\n ForwardX11 yes\n ControlPersist yes\n",
        )
        .expect("written");
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(myxterm_sessions::Engine::System);
        let f = from_entry(&e).expect("valid").for_files();
        let g = ssh_g_with(&config.display().to_string(), &f.command().args).expect("an ssh");
        let has = |l: &str| g.lines().any(|x| x == l);
        for l in [
            "forkafterauthentication no",
            "tunnel false",
            "permitlocalcommand no",
            "requesttty false",
            "clearallforwardings yes",
            "forwardagent no",
            "forwardx11 no",
            "controlmaster true",
            "controlpersist no",
            "sessiontype none",
            "ignoreunknown NotAnOption",
        ] {
            assert!(has(l), "{l}: {g}");
        }
        assert!(!g.contains("reboot") && !g.contains("localforward"), "{g}");
        let client = f.files_remote().expect("a client");
        let mut args = client.options;
        args.push(client.destination);
        let g = ssh_g_with(&config.display().to_string(), &args).expect("an ssh");
        assert!(g.lines().any(|x| x == "forkafterauthentication no"), "{g}");
    }

    /// R1 B1: OpenSSH drops a ProxyCommand once a jump host is set. The system engine refuses proxy + jump hosts, and
    /// a target built around that check still never emits `-J` next to a proxy (it fails closed). Checked on
    /// `ssh -G` output, not on the argv.
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the arguments of the system's ssh, which this edition never starts"
    )]
    fn system_engine_never_lets_a_jump_host_replace_the_proxy() {
        use myxterm_sessions::{Engine, ProxyKind};
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(Engine::System);
        e.ssh.proxy = Some(proxy(ProxyKind::Socks5));
        let t = from_entry(&e).expect("valid");
        if let Some(g) = ssh_g(&t.command().args) {
            let pc = g
                .lines()
                .find(|l| l.starts_with("proxycommand "))
                .unwrap_or_default();
            assert!(pc.contains("--proxy-connect socks5 proxy.corp 1080"), "{g}");
            assert!(!g.lines().any(|l| l.starts_with("proxyjump ")), "{g}");
        }
        e.jump = Some("ops@bastion.example".into());
        let err = from_entry(&e).unwrap_err();
        assert!(err.contains("jump hosts"), "{err}");
        e.ssh.proxy = None;
        e.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert!(from_entry(&e).is_err());
        // Backstop: a target that skipped from_entry.
        let mut raw = from_entry(&myxterm_sessions::entry(
            "db",
            "db.example",
            Some("ops"),
            None,
        ))
        .unwrap();
        raw.jump = Some("bastion.example".into());
        raw.options.proxy = Some(proxy(ProxyKind::Http));
        raw.options.engine = Some(Engine::System);
        let args = raw.command().args;
        assert!(!args.iter().any(|a| a == "-J"), "{args:?}");
        assert!(
            args.iter()
                .any(|a| a == &format!("ProxyCommand={FAIL_CLOSED}")),
            "{args:?}"
        );
        if let Some(g) = ssh_g(&args) {
            assert!(
                g.lines()
                    .any(|l| l == format!("proxycommand {FAIL_CLOSED}")),
                "{g}"
            );
            assert!(!g.lines().any(|l| l.starts_with("proxyjump ")), "{g}");
        }
    }

    #[test]
    fn the_built_in_engine_carries_a_proxy_and_jump_hosts() {
        use myxterm_sessions::{Engine, ProxyKind};
        let mut b = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        b.ssh.engine = Some(Engine::Builtin);
        b.jump = Some("ops@bastion.example".into());
        b.ssh.proxy = Some(proxy(ProxyKind::Socks5));
        assert!(
            from_entry(&b)
                .unwrap()
                .builtin(Some("me"))
                .unwrap()
                .proxy
                .is_some()
        );
    }

    /// R1 B3: `%C` doesn't cover the ProxyCommand, so a proxied session gets its own control socket and never
    /// attaches to a direct session's master to the same user@host:port (terminal and Files alike).
    #[cfg(unix)]
    /// SSH-103: one `SetEnv`, on a master of its own (a master sends its own variables with every session it carries).
    #[test]
    fn variables_go_to_both_engines() {
        use myxterm_sessions::Engine;
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(Engine::System);
        let plain = from_entry(&e).unwrap();
        assert!(!plain.command().args.iter().any(|a| a.starts_with("SetEnv")));
        e.ssh.env = vec!["LANG=de_DE.UTF-8".into(), "A=x y".into()];
        let t = from_entry(&e).unwrap();
        let args = t.command().args;
        assert!(
            args.iter()
                .any(|a| a == r#"SetEnv="LANG=de_DE.UTF-8" "A=x y""#),
            "{args:?}"
        );
        let path = |a: &[String]| a.iter().find(|a| a.starts_with("ControlPath=")).cloned();
        if control_dir().is_some() && !t.is_builtin() {
            assert_ne!(plain.control_key(), t.control_key());
            assert_ne!(path(&plain.command().args), path(&args));
        }
        for bad in ["A=a\"b", "A=a\\b", "A=%h", "A=${HOME}"] {
            e.ssh.engine = Some(Engine::System);
            e.ssh.env = vec![bad.into()];
            // The system client's limits; the App Store edition never uses that one.
            assert_eq!(from_entry(&e).is_err(), !crate::edition::STORE, "{bad}");
            e.ssh.engine = Some(Engine::Builtin);
            let b = from_entry(&e).unwrap().builtin(Some("me")).unwrap();
            assert_eq!(b.env, [("A".to_string(), bad[2..].to_string())]);
        }
        e.ssh.env = vec!["TERM=vt100".into()];
        assert!(from_entry(&e).is_err());
    }

    #[test]
    fn proxied_and_direct_sessions_never_share_a_control_master() {
        use myxterm_sessions::{Engine, ProxyKind};
        if control_dir().is_none() {
            return;
        }
        let path = |t: &SshTarget| {
            t.command()
                .args
                .iter()
                .find_map(|a| a.strip_prefix("ControlPath=").map(str::to_string))
                .expect("control path")
        };
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(Engine::System);
        let direct = path(&from_entry(&e).unwrap());
        assert!(direct.ends_with("/%C"), "{direct}");
        e.ssh.proxy = Some(proxy(ProxyKind::Socks5));
        let socks = from_entry(&e).unwrap();
        let s = path(&socks);
        e.ssh.proxy = Some(proxy(ProxyKind::Http));
        let h = path(&from_entry(&e).unwrap());
        e.ssh.proxy = None;
        e.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        let c = path(&from_entry(&e).unwrap());
        let all = [&direct, &s, &h, &c];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        let name = s.rsplit('/').next().unwrap();
        assert!(
            name.starts_with('p') && name.len() == 40 && !name.contains('%'),
            "{s}"
        );
        // Files uses the same socket as its terminal.
        let files = socks.files_remote().unwrap();
        assert!(
            files
                .options
                .iter()
                .any(|o| o == &format!("ControlPath={s}")),
            "{:?}",
            files.options
        );
        // The socket name is as long as a `%C` one, so it fits wherever those do.
        assert_eq!(s.len(), direct.replace("%C", &"0".repeat(40)).len(), "{s}");
    }

    /// R1 S4: the helper word is an absolute path that exists and has no shell-special characters.
    #[cfg(unix)]
    #[test]
    fn the_helper_path_must_be_absolute_existing_and_plain() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(quote_program(&exe).unwrap(), format!("'{}'", exe.display()));
        assert!(quote_program(std::path::Path::new("myxterm")).is_err());
        assert!(quote_program(std::path::Path::new("/nonexistent/myxterm (deleted)")).is_err());
        let dir = std::env::temp_dir().join(format!("myxterm-s4-{}!x", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("myxterm");
        std::fs::write(&f, b"").unwrap();
        assert!(quote_program(&f).is_err(), "`!` in the path");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_engine_maps_the_proxy() {
        use myxterm_sessions::{Engine, ProxyKind};
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = Some(Engine::Builtin);
        e.ssh.proxy = Some(proxy(ProxyKind::Http));
        let b = from_entry(&e).unwrap().builtin(Some("me")).unwrap();
        match &b.proxy {
            Some(myxterm_ssh::Proxy::Server(p)) => {
                assert_eq!(
                    (p.kind, p.host.as_str(), p.port),
                    (myxterm_ssh::ProxyKind::Http, "proxy.corp", 1080)
                );
                assert!(p.auth.is_none());
            }
            o => panic!("{o:?}"),
        }
        // With a credential the password is fetched while connecting; here only the user name is set.
        e.ssh.proxy.as_mut().unwrap().credential = Some("c-1".into());
        e.ssh.proxy.as_mut().unwrap().username = Some("ana".into());
        let b = from_entry(&e).unwrap().builtin(Some("me")).unwrap();
        match &b.proxy {
            // The sign-in is attached by ssh_tab::prepare through the broker (vault gates), never here.
            Some(myxterm_ssh::Proxy::Server(p)) => assert!(p.auth.is_none()),
            o => panic!("{o:?}"),
        }
        e.ssh.proxy.as_mut().unwrap().credential = None;
        assert!(from_entry(&e).is_err(), "a user name without a password");
        e.ssh.proxy = None;
        e.ssh.proxy_command = ["aws", "ssm", "start-session", "--target", "%h"]
            .map(String::from)
            .to_vec();
        if crate::edition::STORE {
            // It starts no programs: refused with the reason, never connected without the proxy.
            let why = from_entry(&e).unwrap().builtin(Some("me")).unwrap_err();
            assert!(why.contains(crate::edition::proxy_command()), "{why}");
            return;
        }
        let b = from_entry(&e).unwrap().builtin(Some("me")).unwrap();
        assert_eq!(
            b.proxy,
            Some(myxterm_ssh::Proxy::Command(e.ssh.proxy_command.clone()))
        );
        // Backslashes are fine for the built-in engine (no shell at all).
        e.ssh.proxy_command = [r"C:\Tools\plink.exe", "-nc", "%h:%p"]
            .map(String::from)
            .to_vec();
        assert!(from_entry(&e).unwrap().builtin(Some("me")).is_ok());
    }

    #[test]
    fn invalid_saved_sessions_are_refused_with_a_reason() {
        let base = myxterm_sessions::entry("x", "host.example", None, None);
        let bad = |f: &dyn Fn(&mut Entry)| {
            let mut e = base.clone();
            f(&mut e);
            from_entry(&e).is_err()
        };
        assert!(bad(&|e| e.host = String::new()));
        assert!(bad(&|e| e.host = "-oProxyCommand=x".into()));
        assert!(bad(&|e| e.jump = Some("ok@host,-bad".into())));
        assert!(bad(&|e| e.ssh.remote_command = Some("a\nreboot".into())));
        assert!(bad(&|e| e.ssh.keepalive_secs = Some(0)));
        assert!(bad(&|e| e.port = Some(0)));
        assert!(from_entry(&base).is_ok());
    }

    #[test]
    fn mosh_builds_one_ssh_argument_from_validated_fields() {
        let mut e = myxterm_sessions::entry("roam", "dev.example", Some("me"), Some(2222));
        e.kind = myxterm_sessions::Kind::Mosh;
        let mosh = std::path::Path::new("/opt/homebrew/bin/mosh");
        let utf8 = [
            ("LC_ALL", None),
            ("LC_CTYPE", None),
            ("LANG", Some("en_GB.UTF-8")),
        ];
        let c = mosh_command(&e, mosh, "/usr/bin/ssh", Some("/usr/bin:/bin"), &utf8).expect("ok");
        assert_eq!(c.program.as_deref(), Some("/opt/homebrew/bin/mosh"));
        assert_eq!(
            c.args,
            ["--ssh=/usr/bin/ssh -p 2222", "--", "me@dev.example"]
        );
        let path = c
            .env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.as_str());
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert_eq!(
            path,
            Some(format!("/opt/homebrew/bin{sep}/usr/bin:/bin").as_str())
        );
        assert!(
            !c.env.iter().any(|(k, _)| k == "LC_ALL"),
            "a UTF-8 locale is kept"
        );
        assert_eq!(
            display_mosh(&c),
            "mosh '--ssh=/usr/bin/ssh -p 2222' -- me@dev.example"
        );

        // No UTF-8 locale: one is set, since mosh refuses to start without it.
        let c = mosh_command(&e, mosh, "/usr/bin/ssh", None, &[("LANG", Some("C"))]).expect("ok");
        assert!(
            c.env
                .iter()
                .any(|(k, v)| k == "LC_ALL" && v.ends_with("UTF-8"))
        );

        // A key file joins the --ssh value only in a strict character set.
        e.identity_file = Some("~/.ssh/id_ed25519".into());
        let c = mosh_command(&e, mosh, "/usr/bin/ssh", None, &utf8).expect("ok");
        assert_eq!(c.args[0], "--ssh=/usr/bin/ssh -p 2222 -i ~/.ssh/id_ed25519");
        for bad in ["~/my keys/id", "~/k\"; touch x", "-oProxyCommand=x", "a'b"] {
            e.identity_file = Some(bad.into());
            assert!(
                mosh_command(&e, mosh, "/usr/bin/ssh", None, &utf8).is_err(),
                "{bad}"
            );
        }
        e.identity_file = None;
        // An ssh path mosh would split is replaced by plain `ssh`.
        let c = mosh_command(&e, mosh, "C:\\Program Files\\ssh.exe", None, &utf8).expect("ok");
        assert_eq!(c.args[0], "--ssh=ssh -p 2222");
        // Validation is the SSH one; jump hosts are refused.
        e.host = "-oProxyCommand=x".into();
        assert!(mosh_command(&e, mosh, "ssh", None, &utf8).is_err());
        e.host = "dev.example".into();
        e.jump = Some("bastion".into());
        assert!(mosh_command(&e, mosh, "ssh", None, &utf8).is_err());
    }

    #[test]
    fn only_the_first_line_is_used() {
        let t = parse("admin@host\nreboot\n").expect("ok");
        assert_eq!(t.host, "host");
    }

    #[test]
    fn command_uses_structured_args_and_double_dash() {
        let c = parse("ssh -p 2201 tester@127.0.0.1").expect("ok").command();
        assert_eq!(c.program, Some(crate::platform::ssh_program()));
        let n = c.args.len();
        assert_eq!(&c.args[n - 2..], ["--", "tester@127.0.0.1"]);
        assert!(c.args.windows(2).any(|w| w == ["-p", "2201"]));
        assert!(!c.args.iter().any(|a| a.contains("ProxyCommand")));
        #[cfg(unix)]
        if let Some(dir) = control_dir() {
            assert!(
                c.args
                    .contains(&format!("ControlPath={}/%C", dir.display()))
            );
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777,
                0o700
            );
        }
    }

    fn xquartz() -> myxterm_ssh::X11Status {
        myxterm_ssh::X11Status::Available {
            kind: myxterm_ssh::x11::ServerKind::XQuartz,
            display: myxterm_ssh::XDisplay::parse(
                "/private/tmp/com.apple.launchd.a/org.xquartz:0",
                myxterm_ssh::x11::Os::MacOs,
            )
            .unwrap(),
            on_demand: true,
            assumed: false,
        }
    }

    #[test]
    fn system_x11_decisions() {
        let none = myxterm_ssh::X11Status::Unavailable {
            reason: "no X server".into(),
            why: myxterm_ssh::X11Why::NoServer,
        };
        assert_eq!(
            SystemX11::decide(X11Forward::Off, &xquartz()),
            SystemX11::off()
        );
        let u = SystemX11::decide(X11Forward::Untrusted, &xquartz());
        assert_eq!(
            u.display.as_deref(),
            Some("/private/tmp/com.apple.launchd.a/org.xquartz:0")
        );
        assert!(
            u.notice
                .unwrap()
                .starts_with("X11 forwarding (untrusted) to XQuartz")
        );
        let n = SystemX11::decide(X11Forward::Trusted, &none);
        assert!(n.display.is_none());
        assert_eq!(
            n.notice.as_deref(),
            Some("X11 forwarding unavailable: no X server. Connecting without it.")
        );
        assert!(
            n.control_key().is_none(),
            "no X11 option, so the plain master"
        );
        assert!(!n.start_xquartz);
        let stopped = myxterm_ssh::X11Status::Unavailable {
            reason: "XQuartz is installed but DISPLAY isn't set".into(),
            why: myxterm_ssh::X11Why::XQuartzStopped,
        };
        let s = SystemX11::decide(X11Forward::Untrusted, &stopped);
        assert!(s.start_xquartz && s.display.is_none());
        assert_ne!(
            SystemX11::decide(X11Forward::Trusted, &xquartz()).control_key(),
            SystemX11::decide(X11Forward::Untrusted, &xquartz()).control_key()
        );
    }

    /// SSH-018 end to end, system OpenSSH engine: the exact argv and environment MyXterm builds, run against the CI
    /// fixture (real sshd with X11Forwarding + xauth, real Xvfb on :99; scripts/ci/x11-e2e-setup.sh). Ignored and
    /// skipped unless `MYXTERM_X11_E2E=1`.
    #[cfg(unix)]
    #[test]
    #[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
    fn x11_e2e_system_openssh_argv_reaches_xvfb() {
        if std::env::var("MYXTERM_X11_E2E").as_deref() != Ok("1") {
            eprintln!(
                "SKIP: set MYXTERM_X11_E2E=1 with the fixture from scripts/ci/x11-e2e-setup.sh"
            );
            return;
        }
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} not set"));
        let line = format!(
            "ssh -p {} -i {} {}@127.0.0.1",
            var("MYXTERM_X11_E2E_PORT"),
            var("MYXTERM_X11_E2E_KEY"),
            var("MYXTERM_X11_E2E_USER")
        );
        for (mode, want_xtest) in [(X11Forward::Untrusted, false), (X11Forward::Trusted, true)] {
            let mut t = parse(&line).expect("target");
            t.options.set_x11_mode(mode);
            t.options.remote_command = Some(
                "echo \"R=$(xdpyinfo -queryExtensions 2>/dev/null | grep -c XTEST)/$(xdpyinfo 2>/dev/null | awk '/dimensions/{print $2}')/${DISPLAY%%:*}\""
                    .into(),
            );
            let x = t.system_x11();
            assert_eq!(x.display.as_deref(), Some(":99"), "{x:?}");
            let cmd = t.command();
            let mut child = std::process::Command::new(cmd.program.as_deref().unwrap_or("ssh"))
                .args(&cmd.args)
                .envs(cmd.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("ssh");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while child.try_wait().expect("wait").is_none() {
                if std::time::Instant::now() > deadline {
                    let _ = child.kill();
                    panic!("ssh didn't finish within 60 s ({mode:?})");
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let out = child.wait_with_output().expect("output");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let got = stdout
                .lines()
                .find_map(|l| l.trim().strip_prefix("R="))
                .unwrap_or_else(|| {
                    panic!("{mode:?}: no result\nstdout: {stdout}\nstderr: {stderr}")
                })
                .to_string();
            let mut parts = got.split('/');
            let xtest: u32 = parts.next().unwrap().parse().expect("count");
            assert_eq!(
                parts.next(),
                Some("1234x567"),
                "{mode:?} reached the runner's Xvfb: {got}\n{stderr}"
            );
            assert_eq!(parts.next(), Some("localhost"), "{mode:?}: {got}");
            assert_eq!(
                xtest >= 1,
                want_xtest,
                "{mode:?}: XTEST visible = trusted: {got}\n{stderr}"
            );
        }
    }

    #[test]
    fn x11_argv_env_and_separate_masters() {
        let mut t = parse("ssh tester@127.0.0.1").expect("ok");
        let off = t.command();
        assert!(!off.args.iter().any(|a| a.starts_with("ForwardX11")));
        assert!(off.env.is_empty());
        for (mode, want) in [(X11Forward::Untrusted, "no"), (X11Forward::Trusted, "yes")] {
            t.options.set_x11_mode(mode);
            let x = t.system_x11();
            let c = t.command();
            match &x.display {
                Some(d) => {
                    assert!(c.args.windows(2).any(|w| w == ["-o", "ForwardX11=yes"]));
                    assert!(
                        c.args
                            .windows(2)
                            .any(|w| w[0] == "-o" && w[1] == format!("ForwardX11Trusted={want}"))
                    );
                    assert_eq!(c.env[0], ("DISPLAY".to_string(), d.clone()));
                    // XAUTHORITY: inherited, or named explicitly (the real home's ~/.Xauthority).
                    match std::env::var_os("XAUTHORITY").filter(|v| !v.is_empty()) {
                        Some(_) => assert_eq!(c.env.len(), 1),
                        None => assert!(
                            c.env[1..]
                                .iter()
                                .any(|(k, v)| k == "XAUTHORITY" && v.ends_with(".Xauthority")),
                            "{:?}",
                            c.env
                        ),
                    }
                    // Never in the copyable command line.
                    assert!(!display_command(&t).contains("DISPLAY"));
                    #[cfg(unix)]
                    if control_dir().is_some() {
                        let cp = |c: &Command| {
                            c.args
                                .iter()
                                .find(|a| a.starts_with("ControlPath="))
                                .cloned()
                        };
                        assert_ne!(cp(&c), cp(&off), "an X11 tab gets its own master");
                        // Files rides the tab's own master.
                        let files = t.files_remote().unwrap();
                        assert!(files.options.contains(&cp(&c).unwrap()));
                    }
                }
                None => {
                    // No X server on this machine (CI): no X11 option at all, and a notice instead.
                    assert!(!c.args.iter().any(|a| a.starts_with("ForwardX11")));
                    assert!(x.notice.unwrap().contains("unavailable"));
                }
            }
        }
    }

    #[test]
    fn terminal_here_reuses_the_connection_and_quotes_the_folder() {
        let mut t = parse("ssh -p 2201 tester@127.0.0.1").expect("ok");
        t.options.remote_command = Some("tmux attach".into());
        let base = t.command();
        let c = t.command_in_dir("/srv/it's here").expect("cmd");
        let n = c.args.len();
        assert_eq!(
            &c.args[n - 6..],
            [
                "-o",
                "RemoteCommand=none",
                "-t",
                "--",
                "tester@127.0.0.1",
                &myxterm_files::terminal_here_command("/srv/it's here").expect("cmd"),
            ]
        );
        assert!(
            !c.args[n - 1].contains("it's"),
            "the folder never appears in the command line"
        );
        assert!(c.args.windows(2).any(|w| w == ["-p", "2201"]));
        assert!(!c.args.iter().any(|a| a.starts_with("RemoteCommand=tmux")));
        assert!(t.command_in_dir("relative/dir").is_none());
        // Same ControlPath as the terminal: the new pane rides the existing master.
        assert_eq!(
            c.args.iter().find(|a| a.starts_with("ControlPath=")),
            base.args.iter().find(|a| a.starts_with("ControlPath="))
        );
        assert!(t.command_in_dir("/a\0b").is_none());
    }

    /// TERM-126: a session's terminal type reaches the server by every route (system OpenSSH and mosh through
    /// their TERM, the built-in engine in its pty-req), the default sends nothing extra, and a hand-edited value that
    /// isn't valid is refused before anything runs.
    #[test]
    fn the_session_terminal_type_is_sent_by_every_ssh_route() {
        let term_of = |c: &Command| {
            c.env
                .iter()
                .find(|(k, _)| k == "TERM")
                .map(|(_, v)| v.clone())
        };
        let mut e = myxterm_sessions::entry("gear", "192.0.2.7", Some("admin"), None);
        let t = from_entry(&e).expect("valid");
        assert_eq!(t.term, None);
        assert_eq!(term_of(&t.command()), None, "the PTY default applies");
        assert_eq!(
            t.builtin(Some("me")).expect("builtin").term,
            "xterm-256color"
        );
        e.term = Some("VT100".into());
        let t = from_entry(&e).expect("valid");
        assert_eq!(term_of(&t.command()).as_deref(), Some("VT100"));
        assert_eq!(t.builtin(Some("me")).expect("builtin").term, "VT100");
        e.kind = myxterm_sessions::Kind::Mosh;
        let c = mosh_command(
            &e,
            std::path::Path::new("/usr/bin/mosh"),
            "ssh",
            None,
            &[("LANG", Some("C.UTF-8"))],
        )
        .expect("mosh");
        assert_eq!(term_of(&c).as_deref(), Some("VT100"));
        e.term = Some("vt100 -oProxyCommand=x".into());
        assert!(from_entry(&e).unwrap_err().contains("terminal type"));
        // The Files panel's options carry no terminal type (it opens no terminal).
        e.term = Some("vt220".into());
        e.kind = myxterm_sessions::Kind::Ssh;
        let t = from_entry(&e).expect("valid");
        assert!(!t.shared_options().iter().any(|a| a.contains("vt220")));
    }
}
