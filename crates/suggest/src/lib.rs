//! Command suggestions while typing (TERM-147), without UI: which commands may be offered for what is on the line,
//! how much one key takes, and when a command line leaves the host ([`place`]).
//!
//! The caller knows what is typed for sure (a shell prompt with OSC 133 marks) and which commands belong to this host.
//! Nothing here reads or writes anything, and nothing here can press Enter: a text with a line break, a control or an
//! invisible character is refused rather than cleaned, because a cleaned command is another command.

pub mod pastes;
pub mod place;
pub mod secret;

pub use place::Whereabouts;

/// Longest command offered, in bytes. A longer one is no quick completion, and nobody can check it at a glance.
pub const MAX_OFFER: usize = 1024;
/// Commands that match but may not be offered are looked at this often before the search gives up: a history full of
/// them can't make a key slow.
const MAX_REFUSED: usize = 64;

/// "Command suggestions" in Settings > Terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Off,
    /// The list, on its key.
    Key,
    /// The rest of the line in grey while typing, and the list on its key.
    Typing,
}

impl Mode {
    /// What a pane really does. `locked`: a policy holds the setting, which counts as off (a policy may turn a
    /// feature off, never silently on). `guarded`: PROD or ADMIN, where nothing is offered that a stray arrow key
    /// could take.
    pub fn in_pane(self, locked: bool, guarded: bool) -> Mode {
        match self {
            _ if locked => Mode::Off,
            Mode::Typing if guarded => Mode::Key,
            m => m,
        }
    }
}

/// Characters nobody would see in a suggestion: controls (tab and line breaks too), line separators, zero-width
/// characters and direction changes. At least everything the paste guard stops for.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}')
        || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FDD0}'..='\u{FDEF}')
}

/// Whether `text` may be offered at all: one visible line of a sane length that does not look like it holds a secret.
pub fn offerable(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= MAX_OFFER
        && !text.chars().any(unseen)
        && !secret::line_is_secret(text)
}

/// A snippet as one command to offer: a single line without variables (those need their form). The line breaks at its
/// end go; they would only press Enter.
pub fn snippet_line(text: &str) -> Option<String> {
    use myxterm_snippets::Part;
    let text = text.trim_end_matches(['\r', '\n']);
    if text.len() > MAX_OFFER {
        return None;
    }
    let mut line = String::with_capacity(text.len());
    for part in myxterm_snippets::parts(text) {
        match part {
            Part::Text(t) => line.push_str(t),
            Part::Var { .. } => return None,
        }
    }
    offerable(&line).then_some(line)
}

/// What to show in grey after `typed`: the rest of the newest command that starts with it, then of the first such
/// snippet. Upper and lower case count, as they do for the shell. `None` for an empty line: that is no question.
pub fn rest<'a>(
    typed: &str,
    commands: impl Iterator<Item = &'a str>,
    snippets: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    if typed.trim().is_empty() {
        return None;
    }
    let mut refused = 0;
    for text in commands.chain(snippets) {
        let Some(rest) = text.strip_prefix(typed).filter(|r| !r.trim().is_empty()) else {
            continue;
        };
        if offerable(text) {
            return Some(rest);
        }
        refused += 1;
        if refused == MAX_REFUSED {
            break;
        }
    }
    None
}

/// Where an offer comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    Command,
    Snippet,
}

/// The list for `typed`: at most `max` different commands that start with it, newest first, then snippets. On an empty
/// line: the newest commands.
pub fn list<'a>(
    typed: &str,
    commands: impl Iterator<Item = &'a str>,
    snippets: impl Iterator<Item = &'a str>,
    max: usize,
) -> Vec<(&'a str, From)> {
    let mut out: Vec<(&str, From)> = Vec::with_capacity(max);
    let mut refused = 0;
    let all = commands
        .map(|t| (t, From::Command))
        .chain(snippets.map(|t| (t, From::Snippet)));
    for (text, from) in all {
        if out.len() >= max || refused == MAX_REFUSED {
            break;
        }
        if text.strip_prefix(typed).is_none_or(|r| r.trim().is_empty())
            || out.iter().any(|(t, _)| *t == text)
        {
            continue;
        }
        if offerable(text) {
            out.push((text, from));
        } else {
            refused += 1;
        }
    }
    out
}

/// What the word-right key takes of `rest`: up to the end of the next word, as the shell's own word keys move.
pub fn next_word(rest: &str) -> &str {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let start = rest.find(word).unwrap_or(rest.len());
    let end = rest[start..]
        .find(|c| !word(c))
        .map_or(rest.len(), |n| start + n);
    &rest[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest_of<'a>(typed: &str, commands: &[&'a str], snippets: &[&'a str]) -> Option<&'a str> {
        rest(typed, commands.iter().copied(), snippets.iter().copied())
    }

    #[test]
    fn the_newest_command_comes_first_and_snippets_after_all_commands() {
        let history = ["git status", "ls", "git stash", "git status --short"];
        let snippets = ["git status -sb", "journalctl -f"];
        assert_eq!(rest_of("git s", &history, &snippets), Some("tatus"));
        assert_eq!(rest_of("git sta", &history[2..], &snippets), Some("sh"));
        assert_eq!(rest_of("jour", &history, &snippets), Some("nalctl -f"));
        assert_eq!(
            rest_of("git status", &history, &snippets),
            Some(" --short"),
            "the same command offers nothing, a longer one does"
        );
        assert_eq!(rest_of("Git", &history, &snippets), None, "case counts");
        assert_eq!(rest_of("", &history, &snippets), None);
        assert_eq!(rest_of("  ", &history, &snippets), None);
        assert_eq!(rest_of("ls", &["ls  "], &[]), None, "blanks are no offer");
    }

    #[test]
    fn a_command_that_looks_like_it_holds_a_secret_is_not_offered() {
        let history = [
            "mysql -u root -pS3cret db",
            "mysql -u root --password=x",
            "mysql -u root db",
        ];
        assert_eq!(rest_of("mysql", &history, &[]), Some(" -u root db"));
        assert_eq!(rest_of("mysql", &history[..2], &[]), None);
        assert_eq!(rest_of("export", &[], &["export API_TOKEN=abc"]), None);
        let l = list("mysql", history.iter().copied(), [].into_iter(), 8);
        assert_eq!(l, [("mysql -u root db", From::Command)]);
    }

    #[test]
    fn nothing_that_could_press_enter_or_hide_is_offered() {
        for bad in [
            "echo a\nrm -rf x",
            "echo a\r",
            "echo a\n",
            "echo\ta",
            "echo \u{1b}[31m",
            "echo a\u{85}b",
            "echo a\u{2028}b",
            "echo a\u{200b}b",
            "echo \u{202e}abc",
            "echo \u{fdd7}",
        ] {
            assert!(!offerable(bad), "{bad:?}");
            assert_eq!(rest_of("ec", &[bad], &[]), None, "{bad:?}");
            assert!(list("ec", [bad].into_iter(), [bad].into_iter(), 8).is_empty());
        }
        assert!(offerable("echo 'día 日本'"));
        assert!(!offerable(&"x".repeat(MAX_OFFER + 1)));
    }

    #[test]
    fn a_snippet_is_offered_only_as_one_line_without_variables() {
        assert_eq!(snippet_line("uptime\n").as_deref(), Some("uptime"));
        assert_eq!(
            snippet_line("docker ps --format '{{.Names}}'").as_deref(),
            Some("docker ps --format '{{.Names}}'")
        );
        assert_eq!(snippet_line("echo \\{{x}}").as_deref(), Some("echo {{x}}"));
        for no in ["cd /srv\nls", "ping {{host}}", "ping {{host=a}}", "\n", ""] {
            assert_eq!(snippet_line(no), None, "{no:?}");
        }
        assert_eq!(snippet_line("curl -H 'Authorization: x'"), None);
    }

    #[test]
    fn the_list_is_short_and_names_each_command_once() {
        let h: Vec<String> = (0..50).map(|n| format!("cmd {}", n / 2)).collect();
        let l = list(
            "cmd",
            h.iter().map(String::as_str),
            ["cmd 0", "cmd x"].into_iter(),
            8,
        );
        assert_eq!(l.len(), 8);
        assert_eq!((l[0].0, l[7].0), ("cmd 0", "cmd 7"));
        let l = list(
            "",
            ["ls", "ls", "id"].into_iter(),
            ["uptime"].into_iter(),
            8,
        );
        assert_eq!(
            l,
            [
                ("ls", From::Command),
                ("id", From::Command),
                ("uptime", From::Snippet)
            ],
            "an empty line gets the newest commands"
        );
    }

    #[test]
    fn a_word_at_a_time() {
        for (rest, word) in [
            ("tatus --short", "tatus"),
            (" --short -b", " --short"),
            ("/var/log", "/var"),
            (" -b", " -b"),
            (" ..", " .."),
            ("", ""),
            (" größe x", " größe"),
        ] {
            assert_eq!(next_word(rest), word, "{rest:?}");
        }
    }

    #[test]
    fn a_lock_is_off_and_production_never_gets_grey_text() {
        for m in [Mode::Off, Mode::Key, Mode::Typing] {
            assert_eq!(m.in_pane(true, false), Mode::Off);
            assert_eq!(m.in_pane(false, false), m);
            assert_ne!(m.in_pane(false, true), Mode::Typing);
        }
        assert_eq!(Mode::Typing.in_pane(false, true), Mode::Key);
        assert_eq!(Mode::default(), Mode::Off);
    }

    /// The budget is 1 ms per key; a debug build on a slow test machine gets more. `--release --nocapture` prints the
    /// numbers.
    #[test]
    fn the_worst_lookup_is_far_below_a_millisecond() {
        let history: Vec<String> = (0..1000)
            .map(|n| format!("kubectl --context lab -n team-{n} get pods --output wide"))
            .collect();
        let snippets: Vec<String> = (0..2000).map(|n| format!("kubectl rollout {n}")).collect();
        let secret: Vec<String> = (0..1000)
            .map(|n| format!("kubectl --token={n} {}", "x".repeat(900)))
            .collect();
        let time = |typed: &str, h: &[String]| {
            let t = std::time::Instant::now();
            let n = 50;
            for _ in 0..n {
                std::hint::black_box(rest(
                    std::hint::black_box(typed),
                    h.iter().map(String::as_str),
                    snippets.iter().map(String::as_str),
                ));
            }
            t.elapsed() / n
        };
        let miss = time("kubectl --context lab -n zzz", &history);
        let refused = time("kubectl --t", &secret);
        println!("miss in 1000 + 2000: {miss:?}; every match refused: {refused:?}");
        let limit = std::time::Duration::from_millis(if cfg!(debug_assertions) { 20 } else { 1 });
        assert!(miss < limit && refused < limit, "{miss:?} {refused:?}");
    }
}
