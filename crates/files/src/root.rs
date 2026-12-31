//! Files as root (SFTP-101): `sftp-server` run through `sudo` on a command channel of the terminal's connection.
//!
//! Design and review: SUDO_FILES R1 (M1 to M6). What keeps it safe:
//!
//! - The command lines are constants. No path, name or answer is ever part of one: paths travel inside SFTP packets, and
//!   to the *keeper* (below) as whole lines on its standard input.
//! - Nothing is sent before sudo's own prompt with our mark was read (then one line, the password) or before the
//!   program that runs as root said so (then SFTP). One exception: a question without our mark that has stood for two
//!   seconds (PAM's own, or a sudo that doesn't know `-p`) is shown as the server's words, and what the person answers
//!   to it is sent. The keeper answers no such question. The mark says *when* somebody reads, not *who*: whoever controls the
//!   account's start-up files can fake both, as with `sudo` typed in the terminal.
//! - The mode opens and saves single files and lists folders, nothing else: [`refuse`] stops every other request in the
//!   engine, and `sftp-server -p` refuses them on the server.
//! - A file is only opened or saved where nobody but root can change the folders on the way ([`only_roots_folders`]).
//!
//! The keeper is a second run with a fixed program that copies what SFTP can't carry (ACL, extended attributes, SELinux
//! label) from the old file to the finished temporary one, compares them, and names what differs. It answers with fixed
//! words only and never repeats its input.

use crate::remote::{FsError, RemoteFs};
use crate::{BoxFuture, Channels, SftpIo};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

/// The mode ends after this long without a request.
pub const ROOT_IDLE: Duration = Duration::from_secs(10 * 60);
/// Longest answer that is sent to sudo.
const MAX_ANSWER: usize = 1024;
/// Most text read before the program that runs as root said that it runs.
const MAX_SAID: usize = 16 * 1024;
/// sudo's questions of one start: three passwords and a second factor, and then some.
const MAX_QUESTIONS: usize = 6;
/// No word for this long (a request on a phone that nobody answers) ends the start.
const SILENCE: Duration = Duration::from_secs(120);
/// Text without a line end and without our mark that stays the last word this long is a question.
const UNMARKED: Duration = Duration::from_secs(2);
/// The keeper's start, and each of its answers.
const KEEPER_WAIT: Duration = Duration::from_secs(20);

/// Where things are on the server, and whose they must be. Production has one value, [`Place::real`].
#[derive(Debug, Clone)]
pub(crate) struct Place {
    sudo: Vec<String>,
    servers: Vec<String>,
    /// Folders of `cp`, `stat`, `chcon` and `getfacl`.
    tools: Vec<String>,
    /// Besides 0, who may own them and the folders to them, and what the program that runs as root says it is.
    uid: u32,
}

impl Place {
    pub(crate) fn real() -> Place {
        let all = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        Place {
            sudo: all(&[
                "/usr/bin/sudo",
                "/usr/local/bin/sudo",
                "/run/wrappers/bin/sudo",
                "/opt/local/bin/sudo",
                "/usr/pkg/bin/sudo",
            ]),
            servers: all(&[
                "/usr/lib/openssh/sftp-server",
                "/usr/libexec/openssh/sftp-server",
                "/usr/lib/ssh/sftp-server",
                "/usr/libexec/ssh/sftp-server",
                "/usr/libexec/sftp-server",
                "/usr/local/libexec/sftp-server",
                "/usr/lib/misc/sftp-server",
                "/usr/lib64/misc/sftp-server",
            ]),
            tools: all(&["/usr/bin", "/bin"]),
            uid: 0,
        }
    }

    /// Tests: programs and folders of the test's own user.
    #[cfg(any(test, feature = "fake-root"))]
    pub(crate) fn fake(sudo: &str, server: &str, tools: &str, uid: u32) -> Place {
        Place {
            sudo: vec![sudo.into()],
            servers: vec![server.into()],
            tools: vec![tools.into()],
            uid,
        }
    }
}

/// What sudo asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SudoQuestion {
    /// Whose password sudo wants, by its own word (`rootpw`, `targetpw`: not always the account that signed in).
    pub whose: Option<String>,
    /// sudo refused the last answer.
    pub wrong: bool,
    /// Something more after an answer that was not refused: a second factor.
    pub more: bool,
    /// What came with the question. The server's words: cleaned, but nothing vouches for them.
    pub said: Vec<String>,
}

/// The person at the pane answers sudo. Never a stored secret (R1 M3, question 2).
pub trait AskSudo: Send + Sync + 'static {
    /// `None`: cancelled.
    fn ask(&self, question: SudoQuestion) -> BoxFuture<'_, Option<Zeroizing<String>>>;
}

/// Why Files as root didn't start, or ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootStop {
    Cancelled,
    /// No sudo that belongs to root and that only root can change.
    NoSudo,
    /// Nor a `sftp-server` program.
    NoServer,
    NotAllowed,
    /// `requiretty`.
    NeedsTerminal,
    WrongPassword,
    /// Nothing was said for two minutes.
    Silent,
    /// It runs, but not as root.
    NotRoot,
    /// Not used for [`ROOT_IDLE`], also by the clock on the wall (a computer that slept).
    Idle,
    /// The server's or the connection's words.
    Failed(String),
}

/// What a saved file can lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lost {
    /// Extended attributes, or something of the ACL, couldn't be copied.
    Attributes,
    Acl,
    /// The SELinux label.
    Label,
    /// The file has other names (hard links): they keep the old content.
    Links,
    /// It couldn't be checked.
    Unknown,
}

/// `sh` functions of both programs: `safe PATH` is true when the file that PATH leads to, and every folder and link on the
/// way there, belong to root and only root can write to them (R2 S1, check P5): it goes name by name, as the kernel does,
/// and looks at a folder before it follows anything in it. `run` is then the name to run it by: that file itself, or, when
/// it goes by another name (BusyBox and the like tell by the name what to be), PATH. No quote `'`, backslash, `!` or line
/// break in any of our programs, so every login shell (also csh and fish) hands them on unchanged.
fn safe_functions(uid: u32) -> String {
    format!(
        "set -f; LC_ALL=C; PATH=/usr/sbin:/usr/bin:/sbin:/bin; export LC_ALL PATH; \
         ours() {{ l=$(ls -ldnL -- \"$1\" 2>/dev/null </dev/null) || return 1; set -- $l; \
         case $1 in ?????w*|????????w*) return 1;; esac; case $3 in 0|{uid}) return 0;; esac; return 1; }}; \
         safe() {{ at=; todo=$1; hops=0; case $1 in /*) ;; *) return 1;; esac; \
         while [ -n \"$todo\" ]; do \
         case $todo in */*) name=${{todo%%/*}}; todo=${{todo#*/}};; *) name=$todo; todo=;; esac; \
         case $name in \"\"|.) continue;; ..) at=${{at%/*}}; continue;; esac; \
         ours \"${{at:-/}}\" || return 1; \
         if [ -L \"$at/$name\" ]; then hops=$((hops+1)); [ \"$hops\" -le 40 ] || return 1; \
         to=$(readlink \"$at/$name\" 2>/dev/null </dev/null); [ -n \"$to\" ] || return 1; \
         case $to in /*) at=;; esac; todo=$to/$todo; else at=$at/$name; fi; done; \
         ours \"${{at:-/}}\" || return 1; run=$at; [ \"${{at##*/}}\" = \"${{1##*/}}\" ] || run=$1; }}; "
    )
}

/// What `sftp-server` may be asked for: what listing, opening and saving need (R1 S2).
const REQUESTS: &str = "open,close,read,write,lstat,fstat,fsetstat,opendir,readdir,remove,realpath,stat,\
                        posix-rename,fsync,limits";

/// The program that becomes `sftp-server`. The mask matters: the new `shadow` must not be readable while it is written.
fn server_program(place: &Place) -> String {
    format!(
        "{}umask 077; cd /; for f in {}; do if [ -f \"$f\" ] && [ -x \"$f\" ] && safe \"$f\"; then \
         echo \"MYXSUDO1 in $(id -u)\"; exec \"$run\" -u 077 -p {REQUESTS}; fi; done; echo MYXSUDO1 nosftp",
        safe_functions(place.uid),
        place.servers.join(" ")
    )
}

/// The keeper (R1 M6): fixed answers only, no input repeated, absolute paths of regular files only, nothing reads our
/// standard input but `read`.
fn keeper_program(place: &Place) -> String {
    format!(
        "{}umask 077; cd /; echo \"MYXSUDO1 in $(id -u)\"; cp=; stat=; chcon=; acl=; for d in {}; do \
         [ -z \"$cp\" ] && [ -x \"$d/cp\" ] && safe \"$d/cp\" && cp=$run; \
         [ -z \"$stat\" ] && [ -x \"$d/stat\" ] && safe \"$d/stat\" && stat=$run; \
         [ -z \"$chcon\" ] && [ -x \"$d/chcon\" ] && safe \"$d/chcon\" && chcon=$run; \
         [ -z \"$acl\" ] && [ -x \"$d/getfacl\" ] && safe \"$d/getfacl\" && acl=$run; done; \
         [ -n \"$cp\" ] && case $(\"$cp\" --help 2>/dev/null </dev/null) in *--attributes-only*) ;; *) cp=;; esac; \
         if [ -z \"$cp\" ] || [ -z \"$stat\" ]; then echo MYXKEEP1 none; exit 0; fi; echo MYXKEEP1 ready; \
         plain() {{ [ -L \"$1\" ] && return 1; case $1 in /*) [ -f \"$1\" ];; *) return 1;; esac; }}; \
         one() {{ \"$@\" 2>/dev/null </dev/null; }}; \
         keep() {{ r=; one \"$cp\" --attributes-only --preserve=mode,ownership,xattr -- \"$a\" \"$b\" >/dev/null \
         || r=\"$r attributes\"; \
         x=$(one \"$stat\" -c %C -- \"$a\"); y=$(one \"$stat\" -c %C -- \"$b\"); if [ \"$x\" = \"$y\" ]; then :; else \
         [ -n \"$chcon\" ] && one \"$chcon\" --reference=\"$a\" -- \"$b\" >/dev/null; y=$(one \"$stat\" -c %C -- \"$b\"); \
         [ \"$x\" = \"$y\" ] || r=\"$r label\"; fi; \
         if [ -n \"$acl\" ]; then x=$(one \"$acl\" -cpn -- \"$a\"); y=$(one \"$acl\" -cpn -- \"$b\"); \
         [ \"$x\" = \"$y\" ] || r=\"$r acl\"; fi; \
         [ \"$(one \"$stat\" -c %h -- \"$a\")\" = 1 ] || r=\"$r links\"; \
         if [ -n \"$r\" ]; then r=\"lost$r\"; else r=kept; fi; }}; \
         while IFS= read -r w && IFS= read -r a && IFS= read -r b; do r=cannot; \
         [ \"$w\" = keep ] && plain \"$a\" && plain \"$b\" && keep; echo \"MYXKEEP1 $r\"; done",
        safe_functions(place.uid),
        place.tools.join(" ")
    )
}

/// The whole line for the login shell: finds sudo itself (never the PATH's or an alias) and runs `program` as root.
/// `-k` with a command neither uses a cached ticket nor leaves one. `%p` is whose password is asked for; a login name
/// can't hold the `:` that ends the mark.
fn line(place: &Place, program: &str) -> String {
    let find = format!(
        "{}for s in {}; do if [ -u \"$s\" ] && [ -x \"$s\" ] && safe \"$s\"; then \
         exec \"$run\" -k -S -p \"MYXSUDO1 ask %p:\" -- /bin/sh -c \"$1\"; fi; done; echo MYXSUDO1 nosudo",
        safe_functions(place.uid),
        place.sudo.join(" ")
    );
    format!("exec /bin/sh -c '{find}' myxterm-root '{program}'")
}

/// The server's words for a person: no control or direction characters, no empty lines, few and short.
fn clean(text: &str) -> Vec<String> {
    let line = |l: &str| -> String {
        l.chars()
            .filter(|c| !c.is_control() && !crate::is_invisible_format(*c))
            .take(200)
            .collect::<String>()
            .trim()
            .to_string()
    };
    let mut lines: Vec<String> = text.lines().map(line).filter(|l| !l.is_empty()).collect();
    let cut = lines.len().saturating_sub(6);
    lines.drain(..cut);
    lines
}

const ASK: &str = "MYXSUDO1 ask ";

/// sudo's standard error up to its question: (whose password, the words before it).
fn marked(said: &str) -> Option<(Option<String>, &str)> {
    let at = said.find(ASK)?;
    let rest = &said[at + ASK.len()..];
    let name = &rest[..rest.find(':')?];
    // A sudo that doesn't fill it in, or a name nobody should be shown.
    let name = clean(name).pop().filter(|n| n != "%p" && n.len() <= 64);
    let before = &said[..at];
    // sudo-rs (Ubuntu since 25.10) writes "[sudo: PROMPT] Password: ".
    Some((name, before.strip_suffix("[sudo: ").unwrap_or(before)))
}

/// What sudo's last words mean.
fn meaning(said: &str) -> RootStop {
    let s = said.to_ascii_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| s.contains(w));
    if any(&[
        "not in the sudoers",
        "may not run sudo",
        "is not allowed to",
        "not allowed to run",
        // sudo-rs.
        "i'm afraid i can't do that",
    ]) {
        RootStop::NotAllowed
    } else if any(&["must have a tty", "terminal is required"]) {
        RootStop::NeedsTerminal
    } else if any(&["incorrect password attempt", "maximum 3 incorrect"]) {
        RootStop::WrongPassword
    } else {
        RootStop::Failed(clean(said).join(" · "))
    }
}

/// Why sudo ended: what it said last may still be on its way.
async fn last_words(mut all: String, mut said: Vec<u8>, err: &mut Errors) -> RootStop {
    let rest = async {
        while said.len() < MAX_SAID
            && let Some(e) = err.recv().await
        {
            said.extend_from_slice(&e);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), rest).await;
    all.push_str(&String::from_utf8_lossy(&said));
    meaning(&all)
}

/// Who answers a run's questions.
enum Answers<'a> {
    Person(&'a dyn AskSudo),
    /// The keeper's run: the answer that was just right, once, to the same question (R1 M3).
    Again {
        whose: Option<String>,
        secret: Option<Zeroizing<String>>,
    },
}

/// The channel once the program runs as root, and what is worth trying for the keeper.
struct Entered {
    io: Box<dyn SftpIo>,
    /// The last answer, when one question was all sudo had.
    again: Option<(Option<String>, Option<Zeroizing<String>>)>,
}

/// Runs `command` and answers sudo until the program says that it runs as root. What is dropped on the way out closes
/// the channel, which ends sudo and everything under it.
async fn enter(
    channels: &dyn Channels,
    command: String,
    uid: u32,
    mut answers: Answers<'_>,
) -> Result<Entered, RootStop> {
    let (mut io, mut err) = channels
        .open_exec_with_errors(command)
        .await
        .map_err(RootStop::Failed)?;
    let mut out: Vec<u8> = Vec::new();
    let mut said: Vec<u8> = Vec::new();
    let mut read = 0usize;
    // Everything sudo said, for the reason if it ends.
    let mut all = String::new();
    let mut questions = 0usize;
    let mut more = false;
    let mut last: Option<(Option<String>, Zeroizing<String>)> = None;
    let mut errors_open = true;
    loop {
        // Is there a question?
        let text = String::from_utf8_lossy(&said).into_owned();
        let question = marked(&text).map(|(whose, before)| (whose, before.to_string(), true));
        let half_line = !said.is_empty() && !text.ends_with('\n') && !text.contains(ASK);
        let mut byte = [0u8; 1];
        let question = match question {
            Some(q) => Some(q),
            None => tokio::select! {
                n = io.read(&mut byte) => {
                    match n {
                        Ok(1) => {
                            read += 1;
                            if byte[0] != b'\n' {
                                out.push(byte[0]);
                                if read > MAX_SAID {
                                    return Err(RootStop::Failed(String::new()));
                                }
                                continue;
                            }
                            let line = String::from_utf8_lossy(&out).trim_end().to_string();
                            out.clear();
                            match line.strip_prefix("MYXSUDO1 ") {
                                Some("nosudo") => return Err(RootStop::NoSudo),
                                Some("nosftp") => return Err(RootStop::NoServer),
                                Some(id) if id.starts_with("in ") => {
                                    if id[3..].parse() != Ok(uid) {
                                        return Err(RootStop::NotRoot);
                                    }
                                    // From here on standard error is read and thrown away: sudo may stay and warn.
                                    tokio::spawn(async move { while err.recv().await.is_some() {} });
                                    let again = match (questions, last) {
                                        (0, _) => Some((None, None)),
                                        // Only a password sudo asked for by its own mark is given again (check P4).
                                        (_, Some((whose, secret))) if !more => Some((whose, Some(secret))),
                                        _ => None,
                                    };
                                    return Ok(Entered { io, again });
                                }
                                // A login shell's own greeting.
                                _ => {}
                            }
                            None
                        }
                        _ => {
                            drop(io);
                            return Err(last_words(all, said, &mut err).await);
                        }
                    }
                }
                e = err.recv(), if errors_open => {
                    match e {
                        Some(e) => {
                            read += e.len();
                            said.extend_from_slice(&e);
                            if read > MAX_SAID {
                                return Err(RootStop::Failed(clean(&text).join(" · ")));
                            }
                        }
                        None => errors_open = false,
                    }
                    None
                }
                () = tokio::time::sleep(UNMARKED), if half_line => {
                    let (before, words) = text.rsplit_once('\n').unwrap_or(("", &text));
                    Some((None, format!("{before}\n{words}"), false))
                }
                () = tokio::time::sleep(SILENCE), if !half_line => return Err(RootStop::Silent),
            },
        };
        let Some((whose, before, is_marked)) = question else {
            continue;
        };
        questions += 1;
        if questions > MAX_QUESTIONS {
            return Err(RootStop::WrongPassword);
        }
        let wrong = before.to_ascii_lowercase().contains("try again");
        more |= questions > 1 && !wrong;
        all.push_str(&before);
        let answer = match &mut answers {
            Answers::Person(person) => {
                let ask = person.ask(SudoQuestion {
                    whose: whose.clone(),
                    wrong,
                    more: questions > 1 && !wrong,
                    said: clean(
                        &before
                            .replace("Sorry, try again.", "")
                            .replace("sudo: Authentication failed, try again.", ""),
                    ),
                });
                // sudo gives up waiting (its own limit), or the connection ends: the question goes.
                tokio::select! {
                    a = ask => a.ok_or(RootStop::Cancelled)?,
                    _ = io.read(&mut byte) => {
                        drop(io);
                        return Err(last_words(all, Vec::new(), &mut err).await);
                    }
                }
            }
            Answers::Again {
                whose: same,
                secret,
            } => match secret.take() {
                Some(s) if is_marked && questions == 1 && *same == whose => s,
                _ => return Err(RootStop::Cancelled),
            },
        };
        if answer.len() > MAX_ANSWER || answer.contains(['\n', '\r', '\0']) {
            return Err(RootStop::Cancelled);
        }
        // What was said up to here belongs to the question that is answered now.
        while err.try_recv().is_ok() {}
        said.clear();
        let mut bytes = Zeroizing::new(Vec::with_capacity(answer.len() + 1));
        bytes.extend_from_slice(answer.as_bytes());
        bytes.push(b'\n');
        let sent = async {
            io.write_all(&bytes).await?;
            io.flush().await
        };
        sent.await.map_err(|e| RootStop::Failed(e.to_string()))?;
        last = is_marked.then_some((whose, answer));
    }
}

/// The keeper's channel. Taken out while it is asked: one that was interrupted or said something else is never asked
/// again.
pub(crate) struct Keeper(tokio::sync::Mutex<Option<Box<dyn SftpIo>>>);

impl Keeper {
    /// Gives `to` what `from` has and SFTP can't carry. What it hasn't after that; `None`: nobody knows.
    async fn keep(&self, from: &str, to: &str) -> Option<Vec<Lost>> {
        if [from, to].iter().any(|p| p.contains(['\n', '\0'])) {
            return None;
        }
        let mut slot = self.0.lock().await;
        let mut io = slot.take()?;
        let asked = async {
            io.write_all(format!("keep\n{from}\n{to}\n").as_bytes())
                .await
                .ok()?;
            io.flush().await.ok()?;
            short_line(&mut io).await
        };
        let answer = tokio::time::timeout(KEEPER_WAIT, asked).await.ok()??;
        let lost = parse_kept(&answer);
        if lost.is_some() {
            *slot = Some(io);
        }
        lost
    }
}

/// The keeper's answer: one of its fixed sentences, or nothing.
pub(crate) fn parse_kept(line: &str) -> Option<Vec<Lost>> {
    match line.strip_prefix("MYXKEEP1 ")? {
        "kept" => Some(Vec::new()),
        "cannot" => Some(vec![Lost::Unknown]),
        lost => lost
            .strip_prefix("lost ")?
            .split(' ')
            .map(|w| match w {
                "attributes" => Some(Lost::Attributes),
                "acl" => Some(Lost::Acl),
                "label" => Some(Lost::Label),
                "links" => Some(Lost::Links),
                _ => None,
            })
            .collect(),
    }
}

/// One line of at most 100 bytes.
async fn short_line(io: &mut Box<dyn SftpIo>) -> Option<String> {
    let mut line = Vec::new();
    loop {
        match io.read_u8().await.ok()? {
            b'\n' => return String::from_utf8(line).ok(),
            _ if line.len() == 100 => return None,
            b => line.push(b),
        }
    }
}

/// What a back end that runs as root needs from the save path.
pub(crate) struct AsRoot {
    /// Whose folders and files count as root's.
    pub uid: u32,
    keeper: Option<Keeper>,
    /// Files the user was told about that nobody can tell what they lose.
    told: std::cell::RefCell<std::collections::BTreeSet<String>>,
}

impl AsRoot {
    /// Whether ACL, label and other names of a file can be checked here.
    pub fn keeps(&self) -> bool {
        self.keeper.is_some()
    }

    /// The user said to go on with a file that can't be checked.
    pub fn accepted(&self, path: &str) {
        self.told.borrow_mut().insert(path.to_string());
    }

    pub async fn keep(&self, from: &str, to: &str) -> Vec<Lost> {
        match &self.keeper {
            // Once for each file is enough.
            None if self.told.borrow().contains(from) => Vec::new(),
            None => vec![Lost::Unknown],
            Some(k) => (k.keep(from, to).await).unwrap_or_else(|| vec![Lost::Unknown]),
        }
    }
}

/// The first run: `sftp-server`; then, with the same answer, the keeper. The answer is gone (wiped) when this returns.
pub(crate) async fn start(
    channels: &dyn Channels,
    ask: &dyn AskSudo,
    place: &Place,
) -> Result<(Box<dyn SftpIo>, AsRoot), RootStop> {
    let person = Answers::Person(ask);
    let first = enter(
        channels,
        line(place, &server_program(place)),
        place.uid,
        person,
    )
    .await?;
    let keeper = async {
        let (whose, secret) = first.again?;
        let same = Answers::Again { whose, secret };
        let command = line(place, &keeper_program(place));
        let mut io = enter(channels, command, place.uid, same).await.ok()?.io;
        (short_line(&mut io).await? == "MYXKEEP1 ready").then_some(io)
    };
    let keeper = (tokio::time::timeout(KEEPER_WAIT, keeper).await)
        .ok()
        .flatten()
        .map(|io| Keeper(tokio::sync::Mutex::new(Some(io))));
    Ok((
        first.io,
        AsRoot {
            uid: place.uid,
            keeper,
            told: std::cell::RefCell::default(),
        },
    ))
}

/// Folders that aren't files on a disk.
const NOT_FILES: [&str; 3] = ["/proc", "/sys", "/dev"];

/// Refuses `path` (canonical) unless every folder to it belongs to root and only root can write to it. Else another
/// account could put a link in the way between our check and our act, and root would follow it.
pub(crate) async fn only_roots_folders<F: RemoteFs>(
    fs: &F,
    path: &str,
    uid: u32,
) -> Result<(), String> {
    if let Some(d) = NOT_FILES
        .iter()
        .find(|d| path.strip_prefix(**d).is_some_and(|r| r.starts_with('/')))
    {
        return Err(format!("{d} holds no files that can be edited here"));
    }
    if !path.starts_with('/') || path.split('/').any(|s| s == "." || s == "..") {
        return Err(format!("{path} isn't a full path"));
    }
    let mut dir = path;
    while dir != "/" {
        dir = match dir.rfind('/') {
            Some(0) | None => "/",
            Some(i) => &dir[..i],
        };
        let m = fs
            .lstat(dir)
            .await
            .map_err(|e: FsError| format!("couldn't check {dir}: {e}"))?;
        let safe = m.is_dir()
            && m.uid.is_some_and(|u| u == 0 || u == uid)
            && m.permissions.is_some_and(|p| p & 0o022 == 0);
        if !safe {
            return Err(format!(
                "accounts other than root can change the folder {dir}, so root doesn't open or save files below it here \
                 (one of them could swap the file); use sudo in the terminal"
            ));
        }
    }
    Ok(())
}

/// Asked for after the mode was over: a transfer still has to end for the one who asked.
pub(crate) fn end(
    request: crate::Request,
    control: &crate::Control,
    notify: &(dyn Fn(crate::Event) + Send + Sync),
) {
    let was = match request {
        crate::Request::Transfer(t) => Some((t.id(), t.name())),
        crate::Request::Edit(ask) => ask.starts(),
        _ => None,
    };
    if let Some((id, name)) = was {
        control.finish(id);
        notify(crate::Event::TransferFailed {
            id,
            name,
            message: "Files as root had ended (not used for a while); nothing was written".into(),
        });
    }
}

/// Files as root opens and saves single files and lists folders. Everything else is answered here and goes nowhere.
/// `None`: refused.
pub(crate) fn refuse(
    request: crate::Request,
    control: &crate::Control,
    notify: &(dyn Fn(crate::Event) + Send + Sync),
) -> Option<crate::Request> {
    use crate::{Event, Request};
    const WHY: &str = "Files as root only opens and saves single files";
    match request {
        Request::List { .. } | Request::Answer(_) | Request::Ended(_) | Request::Edit(_) => {
            Some(request)
        }
        #[cfg(test)]
        Request::KillTransport => Some(request),
        Request::Transfer(t) if t.is_edit() => Some(Request::Transfer(t)),
        Request::Transfer(t) => {
            control.finish(t.id());
            notify(Event::TransferFailed {
                id: t.id(),
                name: t.name(),
                message: WHY.into(),
            });
            None
        }
        Request::MakeDir { generation, .. } | Request::Op { generation, .. } => {
            notify(Event::OperationFailed {
                message: WHY.into(),
            });
            notify(Event::Error {
                generation,
                message: WHY.into(),
            });
            None
        }
        Request::Preview(crate::preview::Ask::Read { generation, .. }) => {
            notify(Event::Preview {
                generation,
                result: Err(WHY.into()),
            });
            None
        }
        Request::TempFolder => {
            notify(Event::TempFolder(None));
            None
        }
        Request::TermFolder => {
            notify(Event::TermFolder(crate::TermFolder::Unknown));
            None
        }
        Request::Lend(ask) => {
            ask.refuse(WHY);
            None
        }
        Request::Insides { generation, .. } => {
            let found = Err(crate::NoInsides::Unreadable(WHY.into()));
            notify(Event::Insides { generation, found });
            None
        }
        Request::Preview(_) | Request::Count { .. } | Request::RemoveUnfinished(_) => None,
    }
}

/// When the mode was last used, by the computer's clock and by the one on the wall: the first stands still while the
/// computer sleeps (R1 M4).
pub(crate) struct Used {
    at: tokio::time::Instant,
    wall: std::time::SystemTime,
    limit: Duration,
}

impl Used {
    pub fn now(limit: Duration) -> Used {
        Used {
            at: tokio::time::Instant::now(),
            wall: std::time::SystemTime::now(),
            limit,
        }
    }

    pub fn again(&mut self) {
        *self = Used::now(self.limit);
    }

    /// `wall`: the time now. A clock set back counts as over, too.
    pub fn over(&self, wall: std::time::SystemTime) -> bool {
        self.at.elapsed() >= self.limit
            || wall
                .duration_since(self.wall)
                .map_or(true, |d| d >= self.limit)
    }

    pub fn ends(&self) -> tokio::time::Instant {
        self.at + self.limit
    }
}

/// Proof that a person pressed "Files as root" just now: only the handler of that button makes one (a test of the
/// desktop app counts), so nothing that runs for an AI agent, an MCP client, a script or a reconnect can start the mode
/// (SUDO_FILES_R1 S6).
pub struct Press(());

impl Press {
    pub fn by_a_person() -> Press {
        Press(())
    }
}

/// How long typing must have paused after sudo's last question before the terminal takes it again (check P3): sudo gives
/// up in the middle of a word as well, and the rest of a password, with its Enter, is not for the shell.
pub const TYPING_PAUSE: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
struct Asked {
    on: bool,
    /// When it ended, or when something was held back last.
    held: Option<std::time::Instant>,
}

/// Whether sudo is being asked for Files as root. The terminal pane reads it at every key: nothing typed then is for the
/// shell (R2 N2).
#[derive(Debug, Clone, Default)]
pub struct SudoAsked(Arc<std::sync::Mutex<Asked>>);

impl SudoAsked {
    fn state(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_on(&self) -> bool {
        self.state().on
    }

    /// Whether typing is kept from the terminal at `now`: while it asks, and until typing has paused for
    /// [`TYPING_PAUSE`] after that.
    pub fn holds(&self, now: std::time::Instant) -> bool {
        let s = self.state();
        s.on || (s.held).is_some_and(|at| now.saturating_duration_since(at) < TYPING_PAUSE)
    }

    /// Something typed at `now` was kept from the terminal because of [`SudoAsked::holds`].
    pub fn held_back(&self, now: std::time::Instant) {
        self.state().held = Some(now);
    }

    /// On until what this returns is dropped.
    pub fn start(&self) -> Asking {
        self.state().on = true;
        Asking(self.clone())
    }

    /// Tests: the pause is over.
    #[cfg(any(test, feature = "fake-root"))]
    pub fn paused_for_test(&self) {
        self.state().held = None;
    }
}

/// See [`SudoAsked::start`].
pub struct Asking(SudoAsked);

impl Asking {
    /// The person ended it, so no word is half typed: the terminal takes typing at once.
    pub(crate) fn cancelled(self) {
        let asked = self.0.clone();
        drop(self);
        asked.state().held = None;
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        *self.0.state() = Asked {
            on: false,
            held: Some(std::time::Instant::now()),
        };
    }
}

/// How to become root on the terminal's connection.
pub struct RootLogin {
    /// Dropped, however the start ends, before that is told.
    pub(crate) asking: Option<Asking>,
    pub channels: Arc<dyn Channels>,
    pub ask: Arc<dyn AskSudo>,
    pub(crate) place: Place,
    pub(crate) idle: Duration,
}

impl RootLogin {
    pub fn new(channels: Arc<dyn Channels>, ask: Arc<dyn AskSudo>, _: Press) -> RootLogin {
        RootLogin {
            asking: Some(SudoAsked::default().start()),
            channels,
            ask,
            place: Place::real(),
            idle: ROOT_IDLE,
        }
    }

    /// Whether this start still asks.
    pub fn asked(&self) -> SudoAsked {
        (self.asking.as_ref()).map_or_else(SudoAsked::default, |a| a.0.clone())
    }

    /// Tests of this and other crates: a program that plays sudo, a real `sftp-server`, and tools, all of the test's own
    /// user.
    #[cfg(any(test, feature = "fake-root"))]
    pub fn fake(mut self, sudo: &str, server: &str, tools: &str, uid: u32, idle: Duration) -> Self {
        self.place = Place::fake(sudo, server, tools, uid);
        self.idle = idle;
        self
    }
}

/// Standard error of a command, as it comes.
pub type Errors = mpsc::Receiver<Vec<u8>>;

/// A command's input and output, and its standard error apart.
pub type Command = (Box<dyn SftpIo>, Errors);

#[cfg(test)]
mod tests;
