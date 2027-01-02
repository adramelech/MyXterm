//! The docker and podman containers of a host (PROTO-104, CONT-001), and the pods of a cluster ([`kube`]): list them, open a shell or the log of one, start,
//! stop and restart one; and what else the engines keep ([`stock`]).
//!
//! Pure text in, text out: the caller runs [`LIST`], [`look`] or [`act`] over the session's own connection and gives
//! what they printed to [`parse`] or [`parse_act`]; [`Place::command`] is what a new tab runs instead of the login shell.
//!
//! Security: everything the host prints is untrusted. The only thing of it that ever goes into a command is a whole
//! container ID ([`Id`]: exactly 64 hex digits). A shorter one is no identity: docker takes a container *named* like
//! it first. Names, images and ports are for showing. Every command asks first whether the engine manages this very host.

#![forbid(unsafe_code)]

pub mod kube;

/// Most containers shown.
pub const MAX_CONTAINERS: usize = 500;
/// Most bytes of an answer to read.
pub const MAX_ANSWER: usize = 512 * 1024;
const MAX_NAME: usize = 128;
const MAX_TEXT: usize = 300;
const MARK: &str = "MYXCONT1";

/// The start of every command: places a login shell often adds to the path and a plain command doesn't, and `here`,
/// which tells whether engine `$1` manages this host (DOCKER_HOST, a docker context or CONTAINER_HOST can name another).
macro_rules! start {
    () => {
        concat!(
            r#"PATH="$PATH:/usr/local/bin:/opt/homebrew/bin:/opt/local/bin:/snap/bin:$HOME/.local/bin:$HOME/bin"; LC_ALL=C; export PATH LC_ALL; "#,
            r#"here() { if [ "$1" = docker ]; then h=$(docker context inspect --format "{{.Endpoints.docker.Host}}" 2>/dev/null) || h=$DOCKER_HOST; else h=$CONTAINER_HOST; fi; "#,
            r#"case "$h" in ""|unix:*|npipe:*|fd:*) return 0;; esac; return 1; }; "#
        )
    };
}

pub mod stock;

macro_rules! ps {
    () => {
        r##"ps -a --no-trunc --format "{{.ID}}|{{.Names}}|{{.Image}}|{{.Status}}|{{.Ports}}""##
    };
}

/// Lists the containers of docker and podman, each if it is there. One POSIX `sh` program in single quotes without a
/// single quote, backslash, `!` or line break, so every login shell hands it on unchanged. Constant; it only reads.
/// A `docker` that is podman under another name is asked once.
pub const LIST: &str = concat!(
    "exec sh -c '",
    start!(),
    r#"for e in docker podman; do command -v $e >/dev/null 2>&1 || continue; "#,
    r#"if [ $e = docker ] && command -v podman >/dev/null 2>&1; then case "$(docker --version 2>/dev/null)" in podman*) continue;; esac; fi; "#,
    r#"echo "MYXCONT1 engine $e"; if here $e; then $e "#,
    ps!(),
    r#" 2>&1; echo "MYXCONT1 rc $?"; else echo "MYXCONT1 elsewhere $h"; fi; done; echo "MYXCONT1 end"' myxterm-containers"#
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    Docker,
    Podman,
}

impl Engine {
    /// The program's name.
    pub fn program(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::Podman => "podman",
        }
    }

    /// The word on a container tab's plate.
    pub fn plate(self) -> &'static str {
        match self {
            Engine::Docker => "DOCKER",
            Engine::Podman => "PODMAN",
        }
    }
}

/// A whole container ID: 64 hex digits, nothing else. The only part of an answer that goes into a command.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(String);

impl Id {
    pub fn new(text: &str) -> Option<Id> {
        (text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Id(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first 12 digits, for showing.
    pub fn short(&self) -> &str {
        &self.0[..12]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Paused,
    Restarting,
    /// Created, exited, dead, being removed.
    Stopped,
}

/// One container. All text is for showing only: no control or direction characters, of limited length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub engine: Engine,
    pub id: Id,
    /// Its name; the short ID for a name that docker itself wouldn't give.
    pub name: String,
    pub image: String,
    pub state: State,
    /// The engine's own words: "Up 3 hours (healthy)", "Exited (0) 2 days ago".
    pub status: String,
    pub ports: String,
}

/// Why an engine that is there gave no list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// This account may not use the engine's socket.
    NoPermission,
    NotRunning,
    /// It manages another machine: this one. It was not asked.
    Elsewhere(String),
    /// Its own words (for showing).
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The host has neither docker nor podman.
    NoEngine,
    Found(Found),
    /// Not an answer to [`LIST`]: a restricted shell, a device, a cut-off connection.
    NotUnderstood,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// Running ones first, then by name.
    pub list: Vec<Container>,
    /// The engines that answered with a list.
    pub engines: Vec<Engine>,
    pub troubles: Vec<(Engine, Trouble)>,
    /// There were more than [`MAX_CONTAINERS`], or the answer was cut off.
    pub more: bool,
}

/// What a tab shows of a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    Shell,
    Logs,
}

/// A container a tab is in. The tab's command is built from this; nothing ever reads a command back.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub inside: Inside,
    /// For showing.
    pub name: String,
    pub what: What,
}

/// Whose container it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Inside {
    /// docker's or podman's, on the host itself.
    Engine(Engine, Id),
    /// Of a pod in a cluster.
    Pod(Box<kube::PodPlace>),
}

/// What can be done to a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    Start,
    Stop,
    Restart,
}

/// How [`act`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Ok,
    Not(Trouble),
    NotUnderstood,
}

/// `text` for showing: no control characters, none that turn text around or can't be seen, at most `most` characters.
fn shown(text: &str, most: usize) -> String {
    let mut out: String = (text.chars())
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
                    | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
        })
        .take(most + 1)
        .collect();
    if let Some((i, _)) = out.char_indices().nth(most) {
        out.truncate(i);
        out.push('\u{2026}');
    }
    out.trim().to_string()
}

/// A name docker and podman give: letters, digits and `_ . -`, a letter or digit first.
fn is_name(name: &str) -> bool {
    name.len() <= MAX_NAME
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn state(status: &str) -> State {
    if status.starts_with("Up") {
        if status.contains("(Paused)") {
            State::Paused
        } else {
            State::Running
        }
    } else if status.starts_with("Paused") {
        State::Paused
    } else if status.starts_with("Restarting") {
        State::Restarting
    } else {
        State::Stopped
    }
}

fn row(engine: Engine, line: &str) -> Option<Container> {
    let mut f = line.splitn(5, '|');
    let id = Id::new(f.next()?)?;
    // docker adds the names other containers link to this one by ("web,api/web").
    let name = f.next()?.split(',').next().unwrap_or_default();
    let (image, status, ports) = (f.next()?, f.next()?, f.next()?);
    Some(Container {
        engine,
        name: if is_name(name) {
            name.into()
        } else {
            id.short().into()
        },
        image: shown(image, MAX_TEXT),
        state: state(status),
        status: shown(status, MAX_TEXT),
        ports: shown(ports, MAX_TEXT),
        id,
    })
}

/// What an engine's error message means.
fn trouble(said: &str) -> Trouble {
    let s = said.to_ascii_lowercase();
    if s.contains("permission denied") && (s.contains("socket") || s.contains(".sock")) {
        Trouble::NoPermission
    } else if s.contains("daemon running")
        || s.contains("daemon is running")
        || s.contains("cannot connect to")
        || s.contains("failed to connect to")
        || s.contains("unable to connect to")
    {
        Trouble::NotRunning
    } else {
        Trouble::Failed(shown(said, MAX_TEXT))
    }
}

/// The text of an answer, and whether it was longer than is read.
fn text(output: &[u8]) -> (std::borrow::Cow<'_, str>, bool) {
    let cut = output.len() > MAX_ANSWER;
    (
        String::from_utf8_lossy(&output[..output.len().min(MAX_ANSWER)]),
        cut,
    )
}

/// Reads what [`LIST`] or [`look`] printed. A login shell's own greeting before it is skipped.
pub fn parse(output: &[u8]) -> Answer {
    let (text, cut) = text(output);
    let mut found = Found::default();
    let mut engine = None;
    // The last line of an engine's own that is no row: its error message, if it fails.
    let mut said = "";
    let mut ended = false;
    let mut asked = false;
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        // The command sent back by a device has the mark only inside a line.
        if let Some(m) = l.strip_prefix(MARK).map(str::trim) {
            let (word, rest) = m.split_once(' ').unwrap_or((m, ""));
            match (word, engine) {
                ("engine", None) => {
                    engine = match rest {
                        "docker" => Some(Engine::Docker),
                        "podman" => Some(Engine::Podman),
                        _ => return Answer::NotUnderstood,
                    };
                    asked = true;
                    said = "";
                }
                ("rc", Some(e)) => {
                    if rest == "0" {
                        found.engines.push(e);
                    } else {
                        found.troubles.push((e, trouble(said)));
                    }
                    engine = None;
                }
                ("elsewhere", Some(e)) => {
                    let host = shown(rest, MAX_NAME);
                    found.troubles.push((e, Trouble::Elsewhere(host)));
                    engine = None;
                }
                ("end", None) => {
                    ended = true;
                    break;
                }
                _ => return Answer::NotUnderstood,
            }
        } else if let Some(e) = engine {
            match row(e, l) {
                Some(c) if found.list.len() == MAX_CONTAINERS => {
                    let _ = c;
                    found.more = true;
                }
                Some(c) if !found.list.iter().any(|o| o.id == c.id) => found.list.push(c),
                Some(_) => {}
                None if !l.trim().is_empty() => said = l,
                None => {}
            }
        }
    }
    if !asked {
        return if ended {
            Answer::NoEngine
        } else {
            Answer::NotUnderstood
        };
    }
    found.more |= cut || !ended;
    (found.list).sort_by_cached_key(|c| {
        (
            c.state == State::Stopped,
            c.name.to_lowercase(),
            c.id.0.clone(),
        )
    });
    Answer::Found(found)
}

/// Asks about one container again: a list in [`LIST`]'s form with that container, or empty when it is gone.
pub fn look(engine: Engine, id: &Id) -> String {
    format!(
        "exec sh -c '{}echo \"MYXCONT1 engine $1\"; if here \"$1\"; then \"$1\" {} --filter \"id=$2\" 2>&1; \
         echo \"MYXCONT1 rc $?\"; else echo \"MYXCONT1 elsewhere $h\"; fi; echo \"MYXCONT1 end\"' {}",
        start!(),
        ps!(),
        args(engine, id)
    )
}

/// Starts, stops or restarts one container; [`parse_act`] reads what it prints.
pub fn act(act: Act, engine: Engine, id: &Id) -> String {
    let verb = match act {
        Act::Start => "start",
        Act::Stop => "stop",
        Act::Restart => "restart",
    };
    format!(
        "exec sh -c '{}if here \"$1\"; then \"$1\" {verb} \"$2\" 2>&1; echo \"MYXCONT1 rc $?\"; \
         else echo \"MYXCONT1 elsewhere $h\"; fi' {}",
        start!(),
        args(engine, id)
    )
}

/// `$0`, `$1` and `$2` of our programs.
fn args(engine: Engine, id: &Id) -> String {
    format!("myxterm-containers {} {}", engine.program(), id.as_str())
}

/// Reads what [`act`] printed.
pub fn parse_act(output: &[u8]) -> Done {
    let (text, _) = text(output);
    let mut said = "";
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        match l.strip_prefix(MARK).map(str::trim) {
            Some("rc 0") => return Done::Ok,
            Some(m) if m.starts_with("rc ") => return Done::Not(trouble(said)),
            Some(m) => {
                return match m.strip_prefix("elsewhere ") {
                    Some(h) => Done::Not(Trouble::Elsewhere(shown(h, MAX_NAME))),
                    None => Done::NotUnderstood,
                };
            }
            None if !l.trim().is_empty() => said = l,
            None => {}
        }
    }
    Done::NotUnderstood
}

impl Place {
    /// A container of a pod; its name starts with the cluster's.
    pub fn in_pod(pod: kube::PodPlace, what: What) -> Place {
        Place {
            name: pod.label(),
            inside: Inside::Pod(Box::new(pod)),
            what,
        }
    }

    /// The pod, when it is a container of one.
    pub fn pod(&self) -> Option<&kube::PodPlace> {
        match &self.inside {
            Inside::Pod(p) => Some(p),
            Inside::Engine(..) => None,
        }
    }

    /// Tells it from another one of the same name; for showing and comparing.
    pub fn short_id(&self) -> &str {
        match &self.inside {
            Inside::Engine(_, id) => id.short(),
            Inside::Pod(p) => p.uid.as_str().get(..8).unwrap_or_default(),
        }
    }

    /// "podman 3f…", whole: for the tooltip.
    pub fn whole_id(&self) -> String {
        match &self.inside {
            Inside::Engine(e, id) => format!("{} {}", e.program(), id.as_str()),
            Inside::Pod(p) => format!("pod {}", p.uid.as_str()),
        }
    }

    /// The word on the tab's plate.
    pub fn plate(&self) -> &'static str {
        match self.inside {
            Inside::Engine(e, _) => e.plate(),
            Inside::Pod(_) => "K8S",
        }
    }

    /// The command a tab runs to be there. Shell: bash, else sh; a container that has neither, isn't running or is
    /// gone ends with the engine's words and a clear line.
    pub fn command(&self) -> String {
        let (engine, id) = match &self.inside {
            Inside::Engine(e, id) => (*e, id),
            Inside::Pod(p) => return p.remote(self.what),
        };
        let run = match self.what {
            // The try first tells "no shell" from a shell whose last command ended with 127.
            What::Shell => {
                "e=$(\"$1\" exec \"$2\" sh -c : 2>&1); r=$?; if [ $r = 0 ]; then \
                 exec \"$1\" exec -it \"$2\" sh -c \"command -v bash >/dev/null 2>&1 && exec bash; exec sh\"; fi; \
                 gone; case $r in 126|127) echo \"This container has no shell: neither bash nor sh.\";; esac; exit $r"
            }
            What::Logs => {
                "e=$(\"$1\" logs --tail 0 \"$2\" 2>&1); r=$?; if [ $r = 0 ]; then \
                 exec \"$1\" logs --tail 500 -f \"$2\"; fi; gone; exit $r"
            }
        };
        format!(
            "exec sh -c '{}if here \"$1\"; then :; else echo \"$1 on this host manages another machine: $h\"; exit 1; fi; \
             gone() {{ echo \"$e\"; case \"$e\" in *\"o such container\"*) \
             echo \"It was removed or replaced by a new one: look at the containers of this host again.\";; esac; }}; \
             {run}' {}",
            start!(),
            args(engine, id)
        )
    }
}

#[cfg(test)]
mod tests;
