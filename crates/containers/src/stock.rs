//! What docker and podman keep beside the containers (CONT-002): images, volumes, networks and Compose projects.
//! List them, look into one, remove one; start and stop a project.
//!
//! As in the crate's own part everything the engine prints is untrusted. What goes back into a command is a [`Id`], a
//! [`Name`] (letters, digits and `_ . - / : @`, never first a sign) or digits. Names can pass to another thing between
//! a question and its answer, so every act compares on the host first: an image and a network by ID, a volume by the
//! time it was made, a project by the IDs of all its containers and networks. Nothing is ever forced: the engine itself
//! refuses what is in use. Labels are free text that an image can bring along: the engine prints them quoted, on one
//! line, and what is ours in an answer carries a random word.

use std::collections::HashMap;

use crate::{Engine, Id, MARK, MAX_NAME, MAX_TEXT, State, Trouble, shown, state, text, trouble};

/// Most things shown of one kind.
pub const MAX_ITEMS: usize = 1000;
/// Most lines of [`inspect`] shown.
pub const MAX_LINES: usize = 5000;
/// Most containers looked at to find the projects.
const MAX_PARTS: usize = 5000;
/// A project with more containers and networks than this is only shown: all of them are named in a command.
pub const MAX_OF_ONE: usize = 200;

/// A word that marks an answer: hexadecimal digits only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word(String);

impl Word {
    pub fn new() -> Result<Word, getrandom::Error> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b)?;
        Ok(Word(b.iter().map(|b| format!("{b:02x}")).collect()))
    }

    fn mark(&self) -> String {
        format!("{MARK} {} ", self.0)
    }
}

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

/// A container of a project.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Part {
    pub id: Id,
    pub name: String,
}

/// The containers of a Compose project, as their labels tell: those of one name, folder and list of files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: Name,
    pub running: usize,
    /// By ID.
    pub parts: Vec<Part>,
    /// Containers of the same name from another folder or other files. To the engine they are one project.
    pub others: Vec<Id>,
    /// The networks of this name (docker only).
    pub networks: Vec<Part>,
    /// In order, each once.
    pub services: Vec<String>,
    /// Where its file is, on the host.
    pub folder: String,
    pub files: String,
}

impl Project {
    fn is(&self, name: &Name, folder: &str, files: &str) -> bool {
        self.name == *name && self.folder == folder && self.files == files
    }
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
            (Item::Project(p), _)
                if p.parts.len() + p.others.len() + p.networks.len() > MAX_OF_ONE =>
            {
                false
            }
            (Item::Project(p), Act::Start) => p.running < p.parts.len(),
            (Item::Project(p), Act::Stop | Act::Restart) => p.running > 0,
            // podman has no `compose` of its own, and compose would remove those of the other folder too.
            (Item::Project(p), Act::Remove) => self.engine == Engine::Docker && p.others.is_empty(),
            (Item::Network(n), Act::Remove) => !n.fixed,
            (_, Act::Remove) => true,
            _ => false,
        }
    }

    /// The words of our programs: the mark, the engine, the kind, the word it is called by, and what it is compared
    /// with.
    fn args(&self, word: &Word) -> String {
        let (name, same) = match &self.item {
            Item::Image(i) => (
                i.name.as_ref().map_or(i.id.as_str(), Name::as_str),
                i.id.as_str().to_owned(),
            ),
            Item::Volume(v) => (v.name.as_str(), digits(&v.made)),
            Item::Network(n) => (n.id.as_str(), n.id.as_str().to_owned()),
            Item::Project(p) => {
                // In the order of the IDs, as the host sorts them; `_` one that only has the same name, `n` a network.
                let mut all: Vec<(&str, &str)> =
                    p.parts.iter().map(|c| (c.id.short(), "")).collect();
                all.extend(p.others.iter().map(|i| (i.short(), "_")));
                all.sort_unstable();
                let mut nets: Vec<&str> = p.networks.iter().map(|n| n.id.short()).collect();
                nets.sort_unstable();
                all.extend(nets.into_iter().map(|i| (i, "n")));
                let all: Vec<String> = all.iter().map(|(i, of)| format!("{of}{i}")).collect();
                (p.name.as_str(), all.join(" "))
            }
        };
        // The last one may be missing: a volume of a driver that tells no time.
        format!(
            "{} {} {} {name} {same}",
            word.0,
            self.engine.program(),
            self.kind().word()
        )
        .trim_end()
        .to_owned()
    }
}

fn digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).take(60).collect()
}

/// `each`: every engine that is there, once, as [`crate::LIST`] does it; `one` engine `$e` lists kind `$k`.
///
/// The label's name needs a double quote in the template, inside double quotes, without a backslash: awk makes one.
/// `%q`: Go's own quotes, so a label stays on its line whatever is in it.
const LIST: &str = concat!(
    r#"q=$(awk -v f=%c "BEGIN{printf f,34}"); p=com.docker.compose; l() { echo "{{printf $q%q$q ($a$q$p.$1$q)}}"; }; "#,
    r#"one() { case $k in "#,
    r#"image) $e images --no-trunc --format "{{.ID}}|{{.Size}}|{{.CreatedSince}}|{{.Repository}}:{{.Tag}}";; "#,
    r#"volume) set -f; set -- $($e volume ls -q 2>/dev/null | head -n 1001); "#,
    r#"if [ $# = 0 ]; then $e volume ls -q; else $e volume inspect --format "{{.Driver}}|{{.CreatedAt}}|{{.Name}}|{{.Mountpoint}}" "$@"; fi;; "#,
    r#"network) $e network ls --no-trunc --format "{{.ID}}|{{.Driver}}|{{.Name}}";; "#,
    // podman's `.Label` is younger than its `.Labels`.
    r#"project) if [ $e = docker ]; then a=".Label "; else a="index .Labels "; fi; "#,
    r#"$e ps -a --no-trunc --filter label=$p.project --format "{{.ID}}|{{.Status}}|{{.Names}}|$(l project)|$(l service)|$(l project.working_dir)|$(l project.config_files)" || return; "#,
    r#"[ $e = podman ] || $e network ls --no-trunc --filter label=$p.project --format "net|{{.ID}}|{{.Name}}|$(l project)";; "#,
    r#"esac; }; "#,
    r#"for e in docker podman; do command -v $e >/dev/null 2>&1 || continue; "#,
    r#"if [ $e = docker ] && command -v podman >/dev/null 2>&1; then case "$(docker --version 2>/dev/null)" in podman*) continue;; esac; fi; "#,
    r#"m engine $e; if here $e; then one 2>&1; m rc $?; else m elsewhere "$h"; fi; done; m end"#,
);

/// `$1` is the word of this answer. The line before may lack its end.
const MARKED: &str = r#"w=$1; shift; m() { echo; echo "MYXCONT1 $w $*"; }; "#;

/// Lists all of one kind; [`parse`] reads the answer.
pub fn list(word: &Word, kind: Kind) -> String {
    format!(
        "exec sh -c '{}{MARKED}k=$1; {LIST}' myxterm-containers {} {}",
        start!(),
        word.0,
        kind.word()
    )
}

/// `$1` the engine, `$2` the kind, `$3` its name, then what it is compared with. Of a project `$o` are the containers
/// to act on, `$x` all of its name and `$y` its networks.
macro_rules! one {
    () => {
        concat!(
            r#"e=$1; k=$2; n=$3; shift 3; x=$1; said() { m rc $1; exit; }; "#,
            r#"if here "$e"; then :; else m elsewhere "$h"; exit; fi; "#,
            r#"if [ $k = project ]; then x=; y=; o=; for a; do case $a in n*) y="$y ${a#n}";; "#,
            r#"_*) x="$x ${a#_}";; *) x="$x $a"; o="$o $a";; esac; done; fi; "#,
            r#"l=label=com.docker.compose.project=$n; "#,
            r#"same() { case $k in image) i=$("$e" image inspect --format "{{.ID}}" "$n" 2>&1) && i=${i##*:};; "#,
            r#"volume) i=$("$e" volume inspect --format "{{.CreatedAt}}" "$n" 2>&1) && i=$(echo "$i" | tr -cd 0-9);; "#,
            r#"network) i=$("$e" network inspect --format "{{.ID}}" "$n" 2>&1);; "#,
            r#"project) i=$("$e" ps -aq --filter "$l" 2>&1) && i=" "$(echo $(echo "$i" | sort)); r=$?; "#,
            r#"if [ $r = 0 ] && [ "$e" = docker ]; then j=$(docker network ls -q --filter "$l" 2>&1) || { echo "$j"; said 1; }; "#,
            r#"i="$i / "$(echo $(echo "$j" | sort)); x="$x /$y"; [ "$y" ] || x="$x "; fi; [ $r = 0 ];; esac; r=$?; "#,
            r#"[ $r = 0 ] || { echo "$i"; said $r; }; "#,
            r#"[ "$i" = "$x" ] || { m gone; exit; }; }; same; "#
        )
    };
}

/// Does `act` to it if it is still the same one; [`parse_act`] reads what it prints. `None`: this can't be done.
pub fn act(word: &Word, act: Act, thing: &Thing) -> Option<String> {
    // Compose knows which part comes first. It takes a file of its own wherever it is started, and from every folder
    // above: from the root there is one place to look. With a file there, or with another project of the same name, the
    // containers themselves are named.
    let compose = |p: &Project, verb: &str| match p.others.is_empty() {
        true => format!(
            "if [ \"$e\" = docker ] && nofile && docker compose version >/dev/null 2>&1; then \
             docker compose -p \"$n\" {verb} 2>&1; else \"$e\" {verb} $o 2>&1; fi; "
        ),
        false => format!("\"$e\" {verb} $o 2>&1; "),
    };
    let what = match (&thing.item, act) {
        _ if !thing.can(act) => return None,
        (_, Act::Look) => String::new(),
        (Item::Image(_), _) => "\"$e\" rmi \"$n\" 2>&1; ".into(),
        (Item::Volume(_), _) => "\"$e\" volume rm \"$n\" 2>&1; ".into(),
        (Item::Network(_), _) => "\"$e\" network rm \"$n\" 2>&1; ".into(),
        (Item::Project(p), Act::Start) => compose(p, "start"),
        (Item::Project(p), Act::Stop) => compose(p, "stop"),
        (Item::Project(p), Act::Restart) => compose(p, "restart"),
        (Item::Project(_), _) => {
            "docker compose version >/dev/null 2>&1 || { m nocompose; exit; }; \
             nofile || { m file \"$f\"; exit; }; docker compose -p \"$n\" down 2>&1; "
                .into()
        }
    };
    let nofile = match thing.kind() {
        Kind::Project if act != Act::Look => {
            "nofile() { cd /; unset COMPOSE_FILE COMPOSE_PROFILES; for f in /compose.yaml /compose.yml \
             /docker-compose.yaml /docker-compose.yml /.env; do [ -e $f ] && return 1; done; return 0; }; "
        }
        _ => "",
    };
    Some(format!(
        "exec sh -c '{}{MARKED}{}{nofile}{what}said $?' myxterm-containers {}",
        start!(),
        one!(),
        thing.args(word)
    ))
}

/// Everything the engine tells of it, for reading; [`parse_inspect`] reads the answer.
pub fn inspect(word: &Word, thing: &Thing) -> String {
    let what = match thing.kind() {
        Kind::Project => {
            "\"$e\" ps -a --filter \"$l\" --format \"{{.Names}}   {{.Status}}   {{.Image}}   {{.Ports}}\" 2>&1"
        }
        _ => "\"$e\" \"$k\" inspect \"$n\" 2>&1",
    };
    format!(
        "exec sh -c '{}{MARKED}{}m text; {what}; said $?' myxterm-containers {}",
        start!(),
        one!(),
        thing.args(word)
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Ok,
    /// Removed or replaced by another one meanwhile: nothing was done.
    Gone,
    /// Docker's compose plugin isn't on the host.
    NoCompose,
    /// This file on the host would be taken for the project's own.
    File(String),
    Not(Trouble),
    NotUnderstood,
}

/// What an engine's words about one thing of `kind` mean. Only words about that thing itself say that it is gone: "no such
/// host" doesn't. Of a project something else may be missing, after a part of the work was done, so its words are shown.
fn failed(kind: Kind, said: &str) -> Done {
    let s = said.trim().to_ascii_lowercase();
    let gone = match kind {
        Kind::Image => s.contains("no such image") || s.contains("image not known"),
        Kind::Volume => s.contains("no such volume"),
        // Docker: "network <id> not found".
        Kind::Network => {
            s.contains("no such network")
                || s.contains("unable to find network with name")
                || s.split_once("network ")
                    .is_some_and(|(_, l)| l.ends_with("not found"))
        }
        Kind::Project => false,
    };
    match gone {
        true => Done::Gone,
        false => Done::Not(trouble(said)),
    }
}

/// The answer to one act: every line before the mark that ends it goes to `line`; `None`: the text begins.
fn answer<'a>(
    word: &Word,
    kind: Kind,
    text: &'a str,
    mut line: impl FnMut(Option<&'a str>),
) -> Done {
    let (mark, mut said) = (word.mark(), "");
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        let Some(m) = l.strip_prefix(&mark).map(str::trim) else {
            if !l.trim().is_empty() {
                said = l;
            }
            line(Some(l));
            continue;
        };
        return match m.split_once(' ').unwrap_or((m, "")) {
            ("text", _) => {
                line(None);
                continue;
            }
            ("rc", "0") => Done::Ok,
            ("rc", _) => failed(kind, said),
            ("gone", _) => Done::Gone,
            ("nocompose", _) => Done::NoCompose,
            ("file", f) => Done::File(shown(f, MAX_NAME)),
            ("elsewhere", host) => Done::Not(Trouble::Elsewhere(shown(host, MAX_NAME))),
            _ => Done::NotUnderstood,
        };
    }
    Done::NotUnderstood
}

/// Reads what [`act`] printed about a thing of `kind`.
pub fn parse_act(word: &Word, kind: Kind, output: &[u8]) -> Done {
    answer(word, kind, &text(output).0, |_| {})
}

/// Reads what [`inspect`] printed: its lines, for showing, and whether there were more.
pub fn parse_inspect(word: &Word, kind: Kind, output: &[u8]) -> Result<(Vec<String>, bool), Done> {
    let (text, cut) = text(output);
    let (mut lines, mut on, mut more) = (Vec::new(), false, cut);
    let done = answer(word, kind, &text, |l| {
        let Some(l) = l else {
            on = true;
            return;
        };
        if on && lines.len() <= MAX_LINES {
            // Its own indent stays.
            let clean = shown(l, MAX_TEXT);
            let indent = l.len() - l.trim_start_matches(' ').len();
            lines.push(format!("{}{clean}", " ".repeat(indent.min(40))));
        } else {
            more |= on;
        }
    });
    match done {
        Done::Ok => {
            // The empty line that every mark has before it.
            lines.pop_if(|l: &mut String| l.is_empty());
            more |= lines.len() > MAX_LINES;
            lines.truncate(MAX_LINES);
            Ok((lines, more))
        }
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

/// The text in Go's quotes at the start of `t`, and what is behind them. A sign that isn't printed is shown as one that
/// can't be read.
fn quoted(t: &str) -> Option<(String, &str)> {
    let t = t.strip_prefix('"')?;
    let mut out = String::new();
    let mut signs = t.char_indices();
    while let Some((i, c)) = signs.next() {
        match c {
            '"' => return Some((out, &t[i + 1..])),
            '\\' => match signs.next()?.1 {
                c @ ('"' | '\\') => out.push(c),
                _ => out.push('\u{FFFD}'),
            },
            c => out.push(c),
        }
    }
    None
}

/// `n` texts in quotes, with a line between them and nothing behind.
fn labels<const N: usize>(t: &str) -> Option<[String; N]> {
    let mut v = Vec::with_capacity(N);
    let mut t = t;
    for i in 0..N {
        t = if i == 0 { t } else { t.strip_prefix('|')? };
        let (text, rest) = quoted(t)?;
        v.push(text);
        t = rest;
    }
    v.try_into().ok().filter(|_| t.is_empty())
}

/// What a line of the project list is.
enum Piece {
    Container {
        of: Name,
        part: Part,
        up: bool,
        service: String,
        folder: String,
        files: String,
    },
    Network(Name, Part),
}

fn piece(l: &str) -> Option<Piece> {
    let part = |id, name| {
        Some(Part {
            id: Id::new(id)?,
            name: shown(name, MAX_NAME),
        })
    };
    if let Some(l) = l.strip_prefix("net|") {
        let mut f = l.splitn(3, '|');
        let part = part(f.next()?, f.next()?)?;
        let [of] = labels(f.next()?)?;
        return Some(Piece::Network(Name::new(&of)?, part));
    }
    let mut f = l.splitn(4, '|');
    let (id, status, name) = (f.next()?, f.next()?, f.next()?);
    let [of, service, folder, files] = labels(f.next()?)?;
    Some(Piece::Container {
        of: Name::new(&of)?,
        part: part(id, name)?,
        up: state(status) != State::Stopped,
        service: shown(&service, MAX_NAME),
        folder: shown(&folder, MAX_TEXT),
        files: shown(&files, MAX_TEXT),
    })
}

impl Found {
    fn add(&mut self, engine: Engine, piece: Piece) {
        let (of, part, up, service, folder, files) = match piece {
            // They come after the containers.
            Piece::Network(of, net) => {
                for t in self.list.iter_mut().filter(|t| t.engine == engine) {
                    if let Item::Project(p) = &mut t.item
                        && p.name == of
                        && p.networks.len() <= MAX_OF_ONE
                    {
                        p.networks.push(net.clone());
                    }
                }
                return;
            }
            Piece::Container {
                of,
                part,
                up,
                service,
                folder,
                files,
            } => (of, part, up, service, folder, files),
        };
        let known = self.list.iter().position(|t| {
            let same = |p: &Project| p.is(&of, &folder, &files);
            t.engine == engine && matches!(&t.item, Item::Project(p) if same(p))
        });
        if known.is_none() {
            if self.list.len() == MAX_ITEMS {
                self.more = true;
                return;
            }
            self.list.push(Thing {
                engine,
                item: Item::Project(Project {
                    name: of,
                    running: 0,
                    parts: Vec::new(),
                    others: Vec::new(),
                    networks: Vec::new(),
                    services: Vec::new(),
                    folder,
                    files,
                }),
            });
        }
        let at = known.unwrap_or(self.list.len() - 1);
        if let Item::Project(p) = &mut self.list[at].item {
            p.running += usize::from(up);
            p.parts.push(part);
            if !service.is_empty() && !p.services.contains(&service) {
                p.services.push(service);
            }
        }
    }

    /// The projects are complete: which of them the engine takes for one.
    fn relate(&mut self) {
        let mut named: HashMap<(Engine, String), Vec<(usize, Id)>> = HashMap::new();
        for (i, t) in self.list.iter_mut().enumerate() {
            if let Item::Project(p) = &mut t.item {
                p.services.sort();
                p.parts.sort();
                named
                    .entry((t.engine, p.name.as_str().to_owned()))
                    .or_default()
                    .extend(p.parts.iter().map(|c| (i, c.id.clone())));
            }
        }
        for (i, t) in self.list.iter_mut().enumerate() {
            if let Item::Project(p) = &mut t.item {
                let all = &named[&(t.engine, p.name.as_str().to_owned())];
                let others = all.iter().filter(|(of, _)| *of != i);
                // More than can be named in a command: enough to know that.
                p.others = others
                    .take(MAX_OF_ONE + 1)
                    .map(|(_, id)| id.clone())
                    .collect();
            }
        }
    }
}

/// Reads what [`list`] printed. A login shell's own greeting before it is skipped.
pub fn parse(word: &Word, kind: Kind, output: &[u8]) -> Answer {
    let mark = word.mark();
    let (text, cut) = text(output);
    let mut found = Found::default();
    let (mut engine, mut said, mut asked, mut ended, mut parts) = (None, "", false, false, 0);
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        let Some(m) = l.strip_prefix(&mark).map(str::trim) else {
            let Some(e) = engine else { continue };
            if kind == Kind::Project
                && let Some(p) = piece(l)
            {
                parts += 1;
                match parts <= MAX_PARTS {
                    true => found.add(e, p),
                    false => found.more = true,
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
    found.relate();
    // Images without a name last.
    (found.list).sort_by_cached_key(|t| {
        let unnamed = matches!(&t.item, Item::Image(i) if i.name.is_none());
        (unnamed, t.name().to_lowercase(), t.engine.program())
    });
    Answer::Found(found)
}

#[cfg(test)]
#[path = "stock_live.rs"]
mod live;
#[cfg(test)]
#[path = "stock_tests.rs"]
mod tests;
