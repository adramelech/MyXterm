//! Whether a button may press Enter behind the text it put into a terminal (AUTO-001).
//!
//! Three things forbid it always: a PROD session or its machine, a multi-input group, several lines. The rest is there so
//! that it comes only at an empty prompt, and the user can switch that off ("Press Enter only at an empty prompt").
//!
//! Whether an empty prompt waits, a shell that marks its prompts (OSC 133) says itself. Elsewhere the same prompt as before must
//! be back: the one that was on the screen when the user last began to type there, or the first of a new session if it has a name. The tables below show what that means.

use myxterm_terminal::paced::ends_like_prompt;

/// Why no Enter comes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    Prod,
    /// A saved PROD session is at this machine or on the way there.
    ProdPlace,
    Group,
    Lines,
    Admin,
    Away,
    Program,
    Tab,
    Line,
}

/// The terminal and the text for it.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub prod: bool,
    pub prod_place: bool,
    pub group: bool,
    pub admin: bool,
    /// The shell may be on another computer (`ssh` typed here).
    pub away: bool,
    /// A program fills the terminal.
    pub program: bool,
    pub text: &'a str,
    /// `None` once the text is there and only its Enter is due.
    pub line: Option<Line<'a>>,
}

/// The rule. `only_at_prompt`: the user's switch.
pub fn why_not(only_at_prompt: bool, p: &Place) -> Option<Why> {
    let always = [
        (p.prod, Why::Prod),
        (p.prod_place, Why::ProdPlace),
        (p.group, Why::Group),
        (p.text.contains(crate::paste_guard::is_break), Why::Lines),
    ];
    let at_prompt = [
        (p.admin, Why::Admin),
        (p.away || p.line.is_some_and(|l| l.elsewhere()), Why::Away),
        (p.program, Why::Program),
        (p.text.contains('\t'), Why::Tab),
        (p.line.is_some_and(|l| !l.waits_empty()), Why::Line),
    ];
    let asked = at_prompt.into_iter().filter(|_| only_at_prompt);
    (always.into_iter().chain(asked))
        .find(|(forbids, _)| *forbids)
        .map(|(_, why)| why)
}

/// What is known of the line the cursor is on.
#[derive(Clone, Copy)]
pub struct Line<'a> {
    /// Output has come since the last key: the screen isn't older than that.
    pub answered: bool,
    /// The shell marks its prompts: whether the cursor is right behind one.
    pub marked: Option<bool>,
    /// The prompt behind which the user began to type last.
    pub noted: Option<&'a str>,
    /// The text before the cursor.
    pub before: &'a str,
    /// There is text behind the cursor, such as a prompt on the right.
    pub behind: bool,
    /// Something was typed or pasted since the last Enter.
    pub since: bool,
    /// The login shell of a new SSH or local session, nothing was typed or pasted there yet, and its output is still.
    pub first: bool,
}

/// It ends as a prompt does. `45%` is progress.
fn is_prompt(line: &str) -> bool {
    let progress = (line.strip_suffix('%')).is_some_and(|l| l.ends_with(|c: char| c.is_numeric()));
    ends_like_prompt(line) && !progress
}

/// Without what stands in brackets before it: `(venv) ops@web:~$`.
fn bare(mut line: &str) -> &str {
    while let Some((_, rest)) = line.strip_prefix('(').and_then(|l| l.split_once(')')) {
        line = rest.trim_start();
    }
    line
}

/// `root@web` of `[root@web ~]#`, `r1` of `r1(config)#`, `PS`; empty if the prompt is only signs.
fn name(line: &str) -> &str {
    let from = bare(line).trim_start_matches(|c: char| !c.is_alphanumeric());
    let more = |c: char| c.is_alphanumeric() || "@-_.".contains(c);
    from.split(|c| !more(c)).next().unwrap_or_default()
}

/// It begins with its name, as `ops@web:~$` and `[root@web ~]#` do and `# Welcome #` doesn't.
fn names_itself(line: &str) -> bool {
    let line = bare(line);
    (line.strip_prefix('[').unwrap_or(line)).starts_with(char::is_alphanumeric)
}

/// Whether `line` is the prompt `noted` again. One with a name may show another folder or mode; one of signs only is equal.
fn same(noted: &str, line: &str) -> bool {
    let goes_on = line.len() > noted.len() && line.starts_with(noted);
    line == noted || (!name(line).is_empty() && name(line) == name(noted) && !goes_on)
}

/// `line` names another computer behind its `@` than the prompt `noted`.
fn elsewhere(noted: &str, line: &str) -> bool {
    let host = |l| name(l).split_once('@').map(|(_, host)| host);
    matches!((host(noted), host(line)), (Some(a), Some(b)) if a != b)
}

impl Line<'_> {
    fn elsewhere(&self) -> bool {
        self.marked != Some(true)
            && self
                .noted
                .is_some_and(|noted| elsewhere(noted, self.before))
    }

    /// An empty line waits at a prompt. In doubt no: that costs the user one key, a wrong Enter can cost a server.
    pub fn waits_empty(&self) -> bool {
        let line = self.before.trim_end();
        let untouched = !self.since || !self.behind;
        self.answered
            && match (self.marked, self.noted) {
                (Some(at_prompt), _) => at_prompt && untouched,
                (None, Some(noted)) => {
                    is_prompt(line)
                        && same(noted, line)
                        && (!self.since || (line == noted && !self.behind))
                }
                // Nobody typed there yet: a prompt with a name is known at first sight.
                (None, None) => self.first && !self.behind && is_prompt(line) && names_itself(line),
            }
    }
}

/// The prompt to compare with from now on, when the user begins to type behind `line`; `None`: `line` is no prompt, goes on after
/// the old one, is another computer's, or has only signs and ends in `>` (a here-document, `>>> `) where a name is noted.
pub fn note(noted: Option<&str>, line: &str) -> Option<String> {
    let line = line.trim_end();
    let keeps = |old: &str| {
        (line.len() > old.len() && line.starts_with(old))
            || elsewhere(old, line)
            || (line.ends_with('>') && name(line).is_empty() && !name(old).is_empty())
    };
    (is_prompt(line) && !noted.is_some_and(keeps)).then(|| line.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const YES: bool = true;
    const NO: bool = false;

    fn at<'a>(text: &'a str, line: Line<'a>) -> Place<'a> {
        Place {
            prod: false,
            prod_place: false,
            group: false,
            admin: false,
            away: false,
            program: false,
            text,
            line: Some(line),
        }
    }

    /// Whether Enter comes with the switch on, and with it off.
    #[test]
    fn three_things_forbid_it_always_and_the_rest_with_the_switch() {
        let empty = Line {
            answered: true,
            marked: None,
            noted: Some("r1#"),
            before: "r1#",
            behind: false,
            since: false,
            first: false,
        };
        let on = |before: &'static str| Line { before, ..empty };
        let ok = at("uptime", empty);
        let cases = [
            ("an empty prompt", ok, YES, YES),
            ("PROD", Place { prod: true, ..ok }, NO, NO),
            (
                "a machine that is saved as PROD",
                Place {
                    prod_place: true,
                    ..ok
                },
                NO,
                NO,
            ),
            ("a multi-input group", Place { group: true, ..ok }, NO, NO),
            ("two lines", at("id\nmount", empty), NO, NO),
            ("a tab", at("up\tx", empty), NO, YES),
            (
                "an administrator's shell",
                Place { admin: true, ..ok },
                NO,
                YES,
            ),
            ("after ssh", Place { away: true, ..ok }, NO, YES),
            (
                "an editor",
                Place {
                    program: true,
                    ..ok
                },
                NO,
                YES,
            ),
            ("a half typed line", at("uptime", on("r1#no ")), NO, YES),
            (
                "a question for a password",
                at("uptime", on("Password: ")),
                NO,
                YES,
            ),
            ("a pager", at("uptime", on(" --More-- ")), NO, YES),
            (
                "a prompt never seen",
                at(
                    "uptime",
                    Line {
                        noted: None,
                        ..empty
                    },
                ),
                NO,
                YES,
            ),
            (
                "too soon",
                at(
                    "uptime",
                    Line {
                        answered: false,
                        ..empty
                    },
                ),
                NO,
                YES,
            ),
        ];
        for (what, place, strict, off) in cases {
            assert_eq!(why_not(true, &place).is_none(), strict, "{what}, on");
            assert_eq!(why_not(false, &place).is_none(), off, "{what}, off");
        }
        let db = Line {
            noted: Some("ops@web:~$"),
            ..on("ops@db:~$ ")
        };
        // A new session that is back in tmux at once.
        let tmux = Place {
            program: true,
            ..at(
                "uptime",
                Line {
                    first: true,
                    ..empty
                },
            )
        };
        assert_eq!(why_not(true, &tmux), Some(Why::Program));
        assert_eq!(why_not(true, &at("uptime", db)), Some(Why::Away));
        assert_eq!(why_not(false, &at("uptime", db)), None);
    }

    /// Without marks: the prompt noted, the line now, whether an empty line waits.
    #[test]
    fn the_same_prompt_as_before_is_back() {
        for (noted, line, waits) in [
            // The same, or the same name in another folder or mode.
            ("ops@web:~$ ", "ops@web:~$ ", YES),
            ("ops@web:~$ ", "ops@web:~/site$ ", YES),
            ("[root@web ~]# ", "[root@web etc]# ", YES),
            ("web% ", "web% ", YES),
            ("PS C:\\> ", "PS C:\\Users\\ops> ", YES),
            ("C:\\>", "C:\\Users>", YES),
            ("r1#", "r1#", YES),
            ("r1>", "r1#", YES),
            ("r1#", "r1(config)#", YES),
            ("r1(config)#", "r1(config-if)#", YES),
            ("ops@r1> ", "ops@r1# ", YES),
            // What stands in brackets before it is no name.
            ("(base) ops@web:~$ ", "(base) ops@web:/etc$ ", YES),
            ("ops@web:~$ ", "(venv) ops@web:~$ ", YES),
            ("(base) ops@web:~$ ", "(base) ops@db:~$ ", NO),
            // Only signs: exactly the same.
            ("$ ", "$ ", YES),
            ("# ", "# ", YES),
            ("# ", "#### ", NO),
            ("=> ", "####", NO),
            ("$ ", "> ", NO),
            // Another name: `su`, `ssh`, a program with a prompt of its own. One Enter by hand, and it is noted.
            ("ops@web:~$ ", "root@web:~# ", NO),
            ("ops@web:~$ ", "ops@db:~$ ", NO),
            ("ops@web:~$ ", "mysql> ", NO),
            ("ops@web:~$ ", ">>> ", NO),
            // A command that isn't finished.
            ("ops@web:~$ ", "> ", NO),
            ("web% ", "for> ", NO),
            ("web% ", "do> ", NO),
            ("PS C:\\> ", ">> ", NO),
            // Output that ends as a prompt does.
            ("root@web:~# ", "(Reading database ... 45%", NO),
            ("web% ", "web 45%", NO),
            ("root@web:~# ", "######                 27.3%", NO),
            ("root@web:~# ", "####", NO),
            ("root@web:~# ", "Overwrite? [y/n] >", NO),
            // Questions and pagers.
            ("r1#", " --More-- ", NO),
            ("r1#", "Reload? [confirm]", NO),
            ("ops@web:~$ ", "ops@db's password: ", NO),
            ("ops@web:~$ ", "Heslo: ", NO),
            ("ops@web:~$ ", ":", NO),
            ("r1#", "", NO),
            // The line stands there and hasn't run: the menu of zsh, fzf, `!!` that is shown first, a half typed line.
            ("web% ", "web% rm -rf site", NO),
            ("web% ", "web% echo 100%", NO),
            ("% ", "% echo 100%", NO),
            ("ops@web:~$ ", "ops@web:~$ sudo rm $", NO),
            ("r1(config)#", "r1(config)#no ", NO),
        ] {
            let seen = Line {
                answered: true,
                marked: None,
                noted: Some(noted.trim_end()),
                before: line,
                behind: false,
                since: false,
                first: false,
            };
            assert_eq!(seen.waits_empty(), waits, "{noted:?}, then {line:?}");
            assert_eq!(why_not(false, &at("uptime", seen)), None, "off: {line:?}");
            // The screen is older than the last key; nothing was noted yet.
            let early = Line {
                answered: false,
                ..seen
            };
            let first = Line {
                noted: None,
                ..seen
            };
            assert!(!early.waits_empty() && !first.waits_empty(), "{line:?}");
            // `q` in a pager, a pasted configuration, Up and Down: only the very same prompt, with nothing behind the cursor.
            let typed = Line {
                since: true,
                ..seen
            };
            let equal = noted.trim_end() == line.trim_end();
            assert_eq!(typed.waits_empty(), waits && equal, "typed: {line:?}");
            let went_back = Line {
                behind: true,
                ..typed
            };
            assert!(!went_back.waits_empty(), "{line:?}");
            // A prompt on the right.
            let right = Line {
                behind: true,
                ..seen
            };
            assert_eq!(right.waits_empty(), waits, "on the right: {line:?}");
        }
    }

    /// Nothing was typed in a new session yet: the line, whether it is taken for the prompt. It has to name itself.
    #[test]
    fn the_first_prompt_of_a_session_is_known_by_its_name() {
        for (line, waits) in [
            ("ops@testhost:~$ ", YES),
            ("[root@web ~]# ", YES),
            ("(base) ops@web:~$ ", YES),
            ("web% ", YES),
            ("r1#", YES),
            ("r1>", YES),
            ("PS C:\\Users\\test> ", YES),
            // Only signs: it may be anything.
            ("$ ", NO),
            ("# ", NO),
            ("~ # ", NO),
            // A banner, the last login, a password that has to be changed, progress.
            ("####################", NO),
            ("# Authorized users only #", NO),
            ("Last login: Thu Dec 31 09:12:00 2026 from 192.0.2.7", NO),
            ("Current password: ", NO),
            ("New password: ", NO),
            ("Loading modules 45%", NO),
            ("", NO),
            // A menu instead of a shell looks like `r1>`.
            ("Choice> ", YES),
        ] {
            let first = Line {
                answered: true,
                marked: None,
                noted: None,
                before: line,
                behind: false,
                since: false,
                first: true,
            };
            assert_eq!(first.waits_empty(), waits, "{line:?}");
            // Typed already, a start command, a console, tmux; or there is text behind the cursor.
            let later = Line {
                first: false,
                ..first
            };
            let behind = Line {
                behind: true,
                ..first
            };
            assert!(!later.waits_empty() && !behind.waits_empty(), "{line:?}");
        }
    }

    /// With marks: right behind a prompt, text behind the cursor, typed since the last Enter, whether an empty line waits.
    #[test]
    fn a_marked_prompt_decides_itself() {
        for (at_prompt, behind, since, waits) in [
            (true, false, false, YES),
            (true, false, true, YES),
            // A prompt on the right, or the cursor went back in what stands there.
            (true, true, false, YES),
            (true, true, true, NO),
            (false, false, false, NO),
        ] {
            let seen = Line {
                answered: true,
                marked: Some(at_prompt),
                noted: Some("$"),
                before: "$ ",
                behind,
                since,
                first: false,
            };
            assert_eq!(seen.waits_empty(), waits, "{at_prompt} {behind} {since}");
        }
    }

    /// The prompt noted, the line behind which the user begins to type, what is noted then.
    #[test]
    fn the_prompt_is_noted_where_the_user_types() {
        for (noted, line, then) in [
            (None, "r1#", "r1#"),
            (None, "$ ", "$"),
            (Some("r1#"), "r1(config)#", "r1(config)#"),
            (Some("ops@web:~$"), "root@web:~# ", "root@web:~#"),
            (Some("ops@web:~$"), "mysql> ", "mysql>"),
            // Another computer behind the `@`: that is not this session's own prompt.
            (Some("ops@web:~$"), "ops@db:~$ ", "ops@web:~$"),
            (
                Some("(base) ops@web:~$"),
                "(base) root@db:~# ",
                "(base) ops@web:~$",
            ),
            // `sudo sh`, BusyBox. A line that ends in `>` may also be a here-document, so it never takes the place of a name.
            (Some("ops@web:~$"), "# ", "#"),
            (Some("root@web:~#"), "~ # ", "~ #"),
            (Some("ops@web:~$"), "> ", "ops@web:~$"),
            (Some("ops@web:~$"), ">>> ", "ops@web:~$"),
            (Some("$"), "ops@web:~$ ", "ops@web:~$"),
            // No prompt, or a line that stands there.
            (Some("r1#"), " --More-- ", "r1#"),
            (Some("ops@web:~$"), "Password: ", "ops@web:~$"),
            (Some("web%"), "web% echo 100%", "web%"),
            (
                Some("root@web:~#"),
                "(Reading database ... 45%",
                "root@web:~#",
            ),
        ] {
            let new = note(noted, line).or(noted.map(str::to_owned));
            assert_eq!(new.as_deref(), Some(then), "{noted:?}, {line:?}");
        }
        assert_eq!(note(None, "login: "), None);
    }
}
