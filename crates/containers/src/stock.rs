//! What docker and podman keep beside the containers (CONT-002): images, volumes, networks and Compose projects.
//! List them, look into one, remove one; start and stop a project.
//!
//! As in the crate's own part everything the engine prints is untrusted. What goes back into a command is a [`Id`], a
//! [`Name`] (letters, digits and `_ . - / : @`, never first a sign) or digits. Names can pass to another thing between
//! a question and its answer, so every act compares on the host first: an image and a network by ID, a volume by the
//! time it was made. Nothing is ever forced: the engine itself refuses what is in use.

use crate::{Engine, Id, MARK, MAX_NAME, MAX_TEXT, State, Trouble, shown, state, text, trouble};

/// Most things shown of one kind.
pub const MAX_ITEMS: usize = 1000;
/// Most lines of [`inspect`] shown.
pub const MAX_LINES: usize = 5000;
/// Most containers looked at to find the projects.
const MAX_PARTS: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Kind {
    #[default]
    Image,
    Volume,
    Network,
    Project,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Image, Kind::Volume, Kind::Network, Kind::Project];

    fn word(self) -> &'static str {
        match self {
            Kind::Image => "image",
            Kind::Volume => "volume",
            Kind::Network => "network",
            Kind::Project => "project",
        }
    }
}

/// The name of an image, a volume or a project as the engines themselves allow it: safe as a word of a command.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Name(String);

impl Name {
    pub fn new(text: &str) -> Option<Name> {
        let ok = |b: u8| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'/' | b':' | b'@')
        };
        (text.len() <= 255
            && text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            && text.bytes().all(ok))
        .then(|| Name(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub id: Id,
    /// `repository:tag`; `None`: it has none ("dangling").
    pub name: Option<Name>,
    pub size: String,
    pub made: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub name: Name,
    pub driver: String,
    pub made: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub id: Id,
    pub name: String,
    pub driver: String,
    /// The engine's own, which can't be removed.
    pub fixed: bool,
}

/// The containers of a Compose project, as their labels tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: Name,
    pub running: usize,
    pub all: usize,
    /// In order, each once.
    pub services: Vec<String>,
    /// Where its file is, on the host.
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Image(Image),
    Volume(Volume),
    Network(Network),
    Project(Project),
}

/// One thing of an engine. All text is for showing only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thing {
    pub engine: Engine,
    pub item: Item,
}

/// What can be done to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    /// Only whether it is still the same one.
    Look,
    /// A project.
    Start,
    Stop,
    Restart,
    Remove,
}

impl Thing {
    pub fn kind(&self) -> Kind {
        match self.item {
            Item::Image(_) => Kind::Image,
            Item::Volume(_) => Kind::Volume,
            Item::Network(_) => Kind::Network,
            Item::Project(_) => Kind::Project,
        }
    }

    /// The name a person knows it by.
    pub fn name(&self) -> &str {
        match &self.item {
            Item::Image(i) => i.name.as_ref().map_or(i.id.short(), Name::as_str),
            Item::Volume(v) => v.name.as_str(),
            Item::Network(n) => &n.name,
            Item::Project(p) => p.name.as_str(),
        }
    }

    /// Whether this can be done to it.
    pub fn can(&self, act: Act) -> bool {
        match (&self.item, act) {
            (_, Act::Look) => true,
            (Item::Project(p), Act::Start) => p.running < p.all,
            (Item::Project(p), Act::Stop | Act::Restart) => p.running > 0,
            // podman has no `compose` of its own.
            (Item::Project(_), Act::Remove) => self.engine == Engine::Docker,
            (Item::Network(n), Act::Remove) => !n.fixed,
            (_, Act::Remove) => true,
            _ => false,
        }
    }

    /// The words of our programs after the engine: the kind, the word it is called by, and what it is compared with.
    fn args(&self) -> String {
        let (name, same) = match &self.item {
            Item::Image(i) => (
                i.name.as_ref().map_or(i.id.as_str(), Name::as_str),
                i.id.as_str().to_owned(),
            ),
            Item::Volume(v) => (v.name.as_str(), digits(&v.made)),
            Item::Network(n) => (n.id.as_str(), n.id.as_str().to_owned()),
            Item::Project(p) => (p.name.as_str(), String::new()),
        };
        // The last one may be missing: a volume of a driver that tells no time.
        format!(
            "{} {} {name} {same}",
            self.engine.program(),
            self.kind().word()
        )
    }
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).take(60).collect()
}

/// `each`: every engine that is there, once, as [`crate::LIST`] does it; `one` engine `$e` lists kind `$k`.
///
/// The label's name needs a double quote in the template, inside double quotes, without a backslash: awk makes one.
const LIST: &str = concat!(
    r#"q=$(awk -v f=%c "BEGIN{printf f,34}"); p=com.docker.compose; "#,
    r#"one() { case $k in "#,
    r#"image) $e images --no-trunc --format "{{.ID}}|{{.Size}}|{{.CreatedSince}}|{{.Repository}}:{{.Tag}}";; "#,
    r#"volume) set -f; set -- $($e volume ls -q 2>/dev/null | head -n 1001); "#,
    r#"if [ $# = 0 ]; then $e volume ls -q; else $e volume inspect --format "{{.Driver}}|{{.CreatedAt}}|{{.Name}}|{{.Mountpoint}}" "$@"; fi;; "#,
    r#"network) $e network ls --no-trunc --format "{{.ID}}|{{.Driver}}|{{.Name}}";; "#,
    // podman's `.Label` is younger than its `.Labels`.
    r#"project) if [ $e = docker ]; then a=".Label "; else a="index .Labels "; fi; "#,
    r#"$e ps -a --no-trunc --filter label=$p.project --format "{{.ID}}|{{.Status}}|{{$a$q$p.project$q}}|{{$a$q$p.service$q}}|{{$a$q$p.project.working_dir$q}}";; "#,
    r#"esac; }; "#,
    r#"for e in docker podman; do command -v $e >/dev/null 2>&1 || continue; "#,
    r#"if [ $e = docker ] && command -v podman >/dev/null 2>&1; then case "$(docker --version 2>/dev/null)" in podman*) continue;; esac; fi; "#,
    r#"echo "MYXCONT1 engine $e"; if here $e; then one 2>&1; echo "MYXCONT1 rc $?"; "#,
    r#"else echo "MYXCONT1 elsewhere $h"; fi; done; echo "MYXCONT1 end""#,
);

/// Lists all of one kind; [`parse`] reads the answer.
pub fn list(kind: Kind) -> String {
    format!(
        "exec sh -c '{}k=$1; {LIST}' myxterm-containers {}",
        start!(),
        kind.word()
    )
}

/// `$1` the engine, `$2` the kind, `$3` its name, `$4` what it is compared with; `ids` are a project's containers.
macro_rules! one {
    () => {
        concat!(
            r#"e=$1; k=$2; n=$3; x=$4; said() { echo "MYXCONT1 rc $1"; exit; }; "#,
            r#"if here "$e"; then :; else echo "MYXCONT1 elsewhere $h"; exit; fi; "#,
            r#"same() { case $k in image) i=$("$e" image inspect --format "{{.ID}}" "$n" 2>&1) && i=${i##*:};; "#,
            r#"volume) i=$("$e" volume inspect --format "{{.CreatedAt}}" "$n" 2>&1) && i=$(echo "$i" | tr -cd 0-9);; "#,
            r#"network) i=$("$e" network inspect --format "{{.ID}}" "$n" 2>&1);; "#,
            r#"project) i=$("$e" ps -aq --no-trunc --filter "label=com.docker.compose.project=$n" 2>&1);; esac; r=$?; "#,
            r#"[ $r = 0 ] || { echo "$i"; said $r; }; "#,
            r#"if [ $k = project ]; then [ -n "$i" ]; else [ "$i" = "$x" ]; fi || { echo "MYXCONT1 gone"; exit; }; }; same; "#
        )
    };
}

/// Does `act` to it if it is still the same one; [`parse_act`] reads what it prints. `None`: this can't be done.
pub fn act(act: Act, thing: &Thing) -> Option<String> {
    // Compose knows which part comes first. Not in a folder with a file of its own, which it would take instead.
    let compose = |verb: &str, else_: &str| {
        format!(
            "if [ \"$e\" = docker ] && docker compose version >/dev/null 2>&1; then cd /; unset COMPOSE_FILE; \
             docker compose -p \"$n\" {verb} 2>&1; else {else_}; fi; "
        )
    };
    let what = match (&thing.item, act) {
        _ if !thing.can(act) => return None,
        (_, Act::Look) => String::new(),
        (Item::Image(_), _) => "\"$e\" rmi \"$n\" 2>&1; ".into(),
        (Item::Volume(_), _) => "\"$e\" volume rm \"$n\" 2>&1; ".into(),
        (Item::Network(_), _) => "\"$e\" network rm \"$n\" 2>&1; ".into(),
        (Item::Project(_), Act::Start) => compose("start", "\"$e\" start $i 2>&1"),
        (Item::Project(_), Act::Stop) => compose("stop", "\"$e\" stop $i 2>&1"),
        (Item::Project(_), Act::Restart) => compose("restart", "\"$e\" restart $i 2>&1"),
        (Item::Project(_), _) => compose("down", "echo \"MYXCONT1 nocompose\"; exit"),
    };
    Some(format!(
        "exec sh -c '{}{}{what}said $?' myxterm-containers {}",
        start!(),
        one!(),
        thing.args().trim_end()
    ))
}

/// Everything the engine tells of it, for reading; [`parse_inspect`] reads the answer.
pub fn inspect(thing: &Thing) -> String {
    let what = match thing.kind() {
        Kind::Project => {
            "\"$e\" ps -a --filter \"label=com.docker.compose.project=$n\" \
             --format \"{{.Names}}   {{.Status}}   {{.Image}}   {{.Ports}}\" 2>&1"
        }
        _ => "\"$e\" \"$k\" inspect \"$n\" 2>&1",
    };
    format!(
        "exec sh -c '{}{}echo \"MYXCONT1 text\"; {what}; said $?' myxterm-containers {}",
        start!(),
        one!(),
        thing.args().trim_end()
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Ok,
    /// Removed or replaced by another one meanwhile: nothing was done.
    Gone,
    /// Docker's compose plugin isn't on the host.
    NoCompose,
    Not(Trouble),
    NotUnderstood,
}

/// What an engine's words about one thing mean.
fn failed(said: &str) -> Done {
    let s = said.to_ascii_lowercase();
    match s.contains("no such") || s.contains("not known") {
        true => Done::Gone,
        false => Done::Not(trouble(said)),
    }
}

/// The answer to one act: every line before the mark that ends it goes to `line`.
fn answer<'a>(text: &'a str, mut line: impl FnMut(&'a str)) -> Done {
    let mut said = "";
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        let Some(m) = l.strip_prefix(MARK).map(str::trim) else {
            if !l.trim().is_empty() {
                said = l;
            }
            line(l);
            continue;
        };
        return match m.split_once(' ').unwrap_or((m, "")) {
            ("text", _) => {
                line(l);
                continue;
            }
            ("rc", "0") => Done::Ok,
            ("rc", _) => failed(said),
            ("gone", _) => Done::Gone,
            ("nocompose", _) => Done::NoCompose,
            ("elsewhere", host) => Done::Not(Trouble::Elsewhere(shown(host, MAX_NAME))),
            _ => Done::NotUnderstood,
        };
    }
    Done::NotUnderstood
}

/// Reads what [`act`] printed.
pub fn parse_act(output: &[u8]) -> Done {
    answer(&text(output).0, |_| {})
}

/// Reads what [`inspect`] printed: its lines, for showing, and whether there were more.
pub fn parse_inspect(output: &[u8]) -> Result<(Vec<String>, bool), Done> {
    let (text, cut) = text(output);
    let (mut lines, mut on, mut more) = (Vec::new(), false, cut);
    let done = answer(&text, |l| {
        if l.starts_with(MARK) {
            on = true;
        } else if on && lines.len() < MAX_LINES {
            // Its own indent stays.
            let clean = shown(l, MAX_TEXT);
            let indent = l.len() - l.trim_start_matches(' ').len();
            lines.push(format!("{}{clean}", " ".repeat(indent.min(40))));
        } else {
            more |= on;
        }
    });
    match done {
        Done::Ok => Ok((lines, more)),
        // Cut before its end.
        Done::NotUnderstood if on && cut => Ok((lines, true)),
        other => Err(other),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// By name.
    pub list: Vec<Thing>,
    /// The engines that answered with a list.
    pub engines: Vec<Engine>,
    pub troubles: Vec<(Engine, Trouble)>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    NoEngine,
    Found(Found),
    NotUnderstood,
}

fn item(kind: Kind, l: &str) -> Option<Item> {
    let mut f = l.splitn(4, '|');
    // podman says an image's ID without the name of its sum in some versions.
    let id = |t: &str| Id::new(t.strip_prefix("sha256:").unwrap_or(t));
    Some(match kind {
        Kind::Image => Item::Image(Image {
            id: id(f.next()?)?,
            size: shown(f.next()?, MAX_NAME),
            made: shown(f.next()?, MAX_NAME),
            name: Name::new(f.next()?),
        }),
        Kind::Volume => Item::Volume(Volume {
            driver: shown(f.next()?, MAX_NAME),
            made: shown(f.next()?, MAX_NAME),
            name: Name::new(f.next()?)?,
            path: shown(f.next()?, MAX_TEXT),
        }),
        Kind::Network => {
            let (id, driver, name) = (id(f.next()?)?, f.next()?, f.next()?);
            Item::Network(Network {
                id,
                fixed: matches!(name, "bridge" | "host" | "none" | "podman"),
                name: shown(name, MAX_NAME),
                driver: shown(driver, MAX_NAME),
            })
        }
        Kind::Project => return None,
    })
}

/// A container's line of the project list: whose it is, and whether it runs.
fn part(l: &str) -> Option<(Name, bool, String, String)> {
    let mut f = l.splitn(5, '|');
    Id::new(f.next()?)?;
    let up = state(f.next()?) != State::Stopped;
    let name = Name::new(f.next()?)?;
    Some((
        name,
        up,
        shown(f.next()?, MAX_NAME),
        shown(f.next()?, MAX_TEXT),
    ))
}

/// Reads what [`list`] printed. A login shell's own greeting before it is skipped.
pub fn parse(kind: Kind, output: &[u8]) -> Answer {
    let (text, cut) = text(output);
    let mut found = Found::default();
    let (mut engine, mut said, mut asked, mut ended, mut parts) = (None, "", false, false, 0);
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        let Some(m) = l.strip_prefix(MARK).map(str::trim) else {
            let Some(e) = engine else { continue };
            if kind == Kind::Project
                && let Some((name, up, service, folder)) = part(l)
            {
                parts += 1;
                if parts > MAX_PARTS {
                    found.more = true;
                    continue;
                }
                let full = found.list.len() == MAX_ITEMS;
                let at = (found.list.iter_mut()).find_map(|t| match &mut t.item {
                    Item::Project(p) if t.engine == e && p.name == name => Some(p),
                    _ => None,
                });
                match at {
                    Some(p) => {
                        p.all += 1;
                        p.running += usize::from(up);
                        if !service.is_empty() && !p.services.contains(&service) {
                            p.services.push(service);
                        }
                    }
                    None if full => found.more = true,
                    None => found.list.push(Thing {
                        engine: e,
                        item: Item::Project(Project {
                            name,
                            running: usize::from(up),
                            all: 1,
                            services: Some(service)
                                .filter(|s| !s.is_empty())
                                .into_iter()
                                .collect(),
                            folder,
                        }),
                    }),
                }
            } else if let Some(item) = item(kind, l) {
                match found.list.len() < MAX_ITEMS {
                    true => found.list.push(Thing { engine: e, item }),
                    false => found.more = true,
                }
            } else if !l.trim().is_empty() {
                said = l;
            }
            continue;
        };
        match (m.split_once(' ').unwrap_or((m, "")), engine) {
            (("engine", name), None) => {
                engine = match name {
                    "docker" => Some(Engine::Docker),
                    "podman" => Some(Engine::Podman),
                    _ => return Answer::NotUnderstood,
                };
                (asked, said) = (true, "");
            }
            (("rc", rc), Some(e)) => {
                if rc == "0" {
                    found.engines.push(e);
                } else {
                    found.troubles.push((e, trouble(said)));
                }
                engine = None;
            }
            (("elsewhere", host), Some(e)) => {
                let host = shown(host, MAX_NAME);
                found.troubles.push((e, Trouble::Elsewhere(host)));
                engine = None;
            }
            (("end", _), None) => {
                ended = true;
                break;
            }
            _ => return Answer::NotUnderstood,
        }
    }
    if !asked {
        return match ended {
            true => Answer::NoEngine,
            false => Answer::NotUnderstood,
        };
    }
    found.more |= cut || !ended;
    for t in &mut found.list {
        if let Item::Project(p) = &mut t.item {
            p.services.sort();
        }
    }
    // Images without a name last.
    (found.list).sort_by_cached_key(|t| {
        let unnamed = matches!(&t.item, Item::Image(i) if i.name.is_none());
        (unnamed, t.name().to_lowercase(), t.engine.program())
    });
    Answer::Found(found)
}

#[cfg(test)]
#[path = "stock_tests.rs"]
mod tests;
