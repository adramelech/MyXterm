//! The part of Markdown a runbook uses: headings, paragraphs, lists, quotes, lines and fenced code; `code`, **bold**
//! and links inside a line. Anything else is shown as it was typed. Links aren't opened: their address is shown.

/// Most rows of one text; [`crate::MAX_LINES`] lines give fewer.
pub const MAX_ROWS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    Bold,
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Level 1 to 6.
    Heading(u8, Vec<Span>),
    Text(Vec<Span>),
    /// Nesting (0 = outermost), and "•", "3." or a box.
    Item(u8, String, Vec<Span>),
    Quote(Vec<Span>),
    Rule,
    /// One command of a block, on one line. It goes into the terminal when it is pressed, never by itself.
    Command(String),
    /// A line of a block that isn't a command: a comment, an output, another language.
    Code(String),
}

/// Which lines of a fenced block are commands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fence {
    /// Every line that isn't empty or a comment; the sign that joins a line with the next one.
    Shell {
        comment: &'static [&'static str],
        join: char,
    },
    /// What a terminal showed: a line after a prompt is a command, the rest is output.
    Console,
    Other,
}

fn fence(info: &str) -> Fence {
    let word = info.split_whitespace().next().unwrap_or_default();
    let word = word.trim_matches(['{', '}', '.']).to_lowercase();
    match word.as_str() {
        "" | "sh" | "bash" | "shell" | "zsh" | "fish" | "ksh" | "ash" | "dash" => Fence::Shell {
            comment: &["#"],
            join: '\\',
        },
        "powershell" | "pwsh" | "ps1" | "ps" => Fence::Shell {
            comment: &["#"],
            join: '`',
        },
        "cmd" | "bat" | "batch" | "dos" => Fence::Shell {
            comment: &["::", "rem ", "REM "],
            join: '^',
        },
        // Network gear: `!` and `#` begin what isn't a command.
        "cisco" | "ios" | "junos" | "routeros" | "cli" => Fence::Shell {
            comment: &["!", "#"],
            join: '\\',
        },
        "console" | "terminal" | "shell-session" | "sh-session" => Fence::Console,
        _ => Fence::Other,
    }
}

/// "```" or "~~~" at the start of a line: the sign, how many, and what follows.
fn fence_line(line: &str) -> Option<(char, usize, &str)> {
    let l = line.trim_start();
    let sign = l.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = l.chars().take_while(|c| *c == sign).count();
    let rest = l[n..].trim();
    (n >= 3 && !(sign == '`' && rest.contains('`'))).then_some((sign, n, rest))
}

/// Reads a text into rows.
pub fn rows(text: &str) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if out.len() >= MAX_ROWS {
            break;
        }
        if let Some((sign, n, info)) = fence_line(line) {
            flush(&mut para, &mut out);
            let indent = line.len() - line.trim_start().len();
            let inside: Vec<&str> = lines
                .by_ref()
                .take_while(|l| {
                    !fence_line(l)
                        .is_some_and(|(s, m, rest)| s == sign && m >= n && rest.is_empty())
                })
                // A block in a list is indented with it.
                .map(|l| {
                    let own = l.len() - l.trim_start_matches(' ').len();
                    &l[own.min(indent)..]
                })
                .collect();
            block(fence(info), &inside, &mut out);
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            flush(&mut para, &mut out);
        } else if let Some(row) = own_row(line) {
            flush(&mut para, &mut out);
            out.push(row);
        } else if let Some(Row::Item(_, _, spans) | Row::Quote(spans)) = out
            .last_mut()
            .filter(|_| para.is_empty() && line.starts_with([' ', '\t']))
        {
            // An item that goes on in the next line.
            spans.push(plain(" "));
            spans.extend(inline(t));
        } else {
            para.push(t);
        }
    }
    flush(&mut para, &mut out);
    out.truncate(MAX_ROWS);
    out
}

fn flush(para: &mut Vec<&str>, out: &mut Vec<Row>) {
    if !para.is_empty() {
        out.push(Row::Text(inline(&para.join(" "))));
        para.clear();
    }
}

/// A line that is a row by itself.
fn own_row(line: &str) -> Option<Row> {
    let indent = line
        .chars()
        .take_while(|c| c.is_whitespace())
        .map(|c| if c == '\t' { 4 } else { 1 });
    let depth = (indent.sum::<usize>() / 2).min(6) as u8;
    let t = line.trim();
    let level = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&level)
        && let Some(rest) = t[level..].strip_prefix(' ')
    {
        let rest = rest.trim().trim_end_matches('#').trim_end();
        return Some(Row::Heading(level as u8, inline(rest)));
    }
    let signs: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    if signs.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|s| signs.replace(s, "").is_empty())
    {
        return Some(Row::Rule);
    }
    if let Some(rest) = t.strip_prefix('>') {
        return Some(Row::Quote(inline(rest.trim())));
    }
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|s| t.strip_prefix(s)) {
        let rest = rest.trim_start();
        let (mark, rest) = match rest.get(..4) {
            Some("[ ] ") => ("\u{2610}", &rest[4..]),
            Some("[x] " | "[X] ") => ("\u{2611}", &rest[4..]),
            _ => ("\u{2022}", rest),
        };
        return Some(Row::Item(depth, mark.into(), inline(rest)));
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits)
        && let Some(rest) = t[digits..]
            .strip_prefix(". ")
            .or(t[digits..].strip_prefix(") "))
    {
        return Some(Row::Item(depth, format!("{}.", &t[..digits]), inline(rest)));
    }
    None
}

fn block(kind: Fence, lines: &[&str], out: &mut Vec<Row>) {
    let mut lines = lines.iter();
    while let Some(line) = lines.next() {
        let t = line.trim();
        out.push(match kind {
            Fence::Shell { comment, join } => {
                if t.is_empty() || comment.iter().any(|c| t.starts_with(c)) {
                    Row::Code((*line).to_owned())
                } else {
                    let mut one = t.to_owned();
                    // One command over several lines is one line in the terminal.
                    while one.ends_with(join) && !one.ends_with(&format!("{join}{join}")) {
                        one.pop();
                        let Some(next) = lines.next() else { break };
                        one = format!("{} {}", one.trim_end(), next.trim());
                    }
                    Row::Command(one.trim_end().to_owned())
                }
            }
            Fence::Console => match ["$ ", "# ", "> ", "% "]
                .iter()
                .find_map(|p| t.strip_prefix(p))
            {
                Some(c) if !c.trim().is_empty() => Row::Command(c.trim().to_owned()),
                _ => Row::Code((*line).to_owned()),
            },
            Fence::Other => Row::Code((*line).to_owned()),
        });
    }
}

fn plain(text: &str) -> Span {
    Span {
        text: text.into(),
        style: Style::Plain,
    }
}

/// `code`, **bold** and links of one line.
fn inline(text: &str) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut add = |t: &str, style: Style| {
        if t.is_empty() {
            return;
        }
        match out.last_mut().filter(|s| s.style == style) {
            Some(s) => s.text.push_str(t),
            None => out.push(Span {
                text: t.into(),
                style,
            }),
        }
    };
    let mut rest = text;
    // Where the last ")" is: a "[" behind it is no link, and isn't searched for one. Many of them would make the search
    // as long as the text each time.
    let last_close = text.rfind(')').unwrap_or(0);
    // Up to the next sign that may begin something.
    while let Some(i) = rest.find(['`', '*', '_', '[', '\\']) {
        let before = rest[..i].chars().next_back();
        add(&rest[..i], Style::Plain);
        rest = &rest[i..];
        let first = rest.chars().next().unwrap_or_default();
        let taken = match first {
            '\\' => rest[1..]
                .chars()
                .next()
                .filter(char::is_ascii_punctuation)
                .map(|c| {
                    add(&rest[1..1 + c.len_utf8()], Style::Plain);
                    1 + c.len_utf8()
                }),
            '`' => rest[1..].find('`').filter(|n| *n > 0).map(|n| {
                add(&rest[1..1 + n], Style::Code);
                n + 2
            }),
            '[' if text.len() - rest.len() >= last_close => None,
            '[' => link(rest).map(|(shown, len)| {
                add(&shown, Style::Plain);
                len
            }),
            // Not inside a word: `my_file_name` stays.
            _ if before.is_some_and(char::is_alphanumeric) => None,
            _ => ["**", "__"]
                .iter()
                .find(|s| rest.starts_with(**s))
                .and_then(|s| {
                    let n = rest[2..].find(s).filter(|n| *n > 0)?;
                    add(&rest[2..2 + n], Style::Bold);
                    Some(n + 4)
                }),
        };
        let taken = taken.unwrap_or_else(|| {
            add(&rest[..first.len_utf8()], Style::Plain);
            first.len_utf8()
        });
        rest = &rest[taken..];
    }
    add(rest, Style::Plain);
    out
}

/// `[words](address)` as "words (address)", and its length in the text.
fn link(text: &str) -> Option<(String, usize)> {
    // The words end before the next "[", which may begin the real one.
    let words = text[1..].find('[').map_or(text, |n| &text[..n + 1]);
    let end = words.find("](")?;
    let close = text[end..].find(')')? + end;
    let (words, address) = (&text[1..end], text[end + 2..close].trim());
    if address.is_empty() {
        return None;
    }
    let shown = match words == address {
        true => address.to_owned(),
        false => format!("{words} ({address})"),
    };
    Some((shown, close + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn many_brackets_are_read_once() {
        let begun = std::time::Instant::now();
        for t in [
            "[".repeat(200_000),
            format!("{}a](b) {}", "[".repeat(200_000), "[".repeat(200_000)),
            "[](".repeat(60_000),
        ] {
            assert!(!rows(&t).is_empty());
        }
        assert!(begun.elapsed().as_secs() < 5, "{:?}", begun.elapsed());
    }

    fn commands(t: &str) -> Vec<String> {
        rows(t)
            .into_iter()
            .filter_map(|r| match r {
                Row::Command(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_runbook_becomes_rows() {
        let all = rows(
            "# Restart the shop #\nFirst look\nat the load.\n\n- one\n  goes on\n  1. two\n- [x] done\n> careful\n---\n\
             ```sh\n# not this\nuptime\n\nsystemctl restart \\\n  shop\n```\nend",
        );
        assert!(matches!(&all[0], Row::Heading(1, s) if text(s) == "Restart the shop"));
        assert!(matches!(&all[1], Row::Text(s) if text(s) == "First look at the load."));
        assert!(
            matches!(&all[2], Row::Item(0, m, s) if m == "\u{2022}" && text(s) == "one goes on")
        );
        assert!(matches!(&all[3], Row::Item(1, m, s) if m == "1." && text(s) == "two"));
        assert!(matches!(&all[4], Row::Item(0, m, _) if m == "\u{2611}"));
        assert!(matches!(&all[5], Row::Quote(_)));
        assert_eq!(all[6], Row::Rule);
        assert_eq!(all[7], Row::Code("# not this".into()));
        assert_eq!(all[8], Row::Command("uptime".into()));
        assert_eq!(all[10], Row::Command("systemctl restart shop".into()));
        assert!(matches!(&all[11], Row::Text(_)));
        assert_eq!(all.len(), 12);
    }

    #[test]
    fn only_command_lines_are_commands() {
        assert_eq!(commands("uptime\n`reboot`\n    reboot"), [""; 0]);
        assert_eq!(commands("```yaml\nrun: reboot\n```"), [""; 0]);
        assert_eq!(
            commands("```console\n$ uptime\n 10:00 up 3 days\n# reboot\n$ \n```"),
            ["uptime", "reboot"]
        );
        assert_eq!(
            commands("```powershell\nGet-Process `\n  -Name x\n```"),
            ["Get-Process -Name x"]
        );
        assert_eq!(commands("~~~\nls ```\n~~~"), ["ls ```"]);
        // A block without its end goes to the end of the text; one that ends with a join too.
        assert_eq!(commands("```\nls \\"), ["ls"]);
        assert_eq!(commands("- a\n  ```\n  ls\n  ```\n- b"), ["ls"]);
        // Two signs are the sign itself.
        assert_eq!(commands("```\necho a\\\\\nls\n```"), ["echo a\\\\", "ls"]);
    }

    #[test]
    fn a_command_never_has_a_line_break() {
        for t in [
            "```\na\rb\n```",
            "```\na \\\nb \\\n\\\nc\n```",
            "```console\n$ a\u{b}b\n```",
        ] {
            for c in commands(t) {
                assert!(!c.contains('\n') && !c.is_empty(), "{c:?}");
            }
        }
    }

    #[test]
    fn signs_inside_a_line() {
        let s = inline(
            "Use `ls -l` and **all** of my_file_name, 2 * 3, \\*so\\* [docs](https://example.test/a) [x]",
        );
        assert_eq!(
            text(&s),
            "Use ls -l and all of my_file_name, 2 * 3, *so* docs (https://example.test/a) [x]"
        );
        let of = |st: Style| {
            s.iter()
                .filter(|x| x.style == st)
                .map(|x| x.text.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            (of(Style::Code), of(Style::Bold)),
            (vec!["ls -l"], vec!["all"])
        );
        for t in [
            "",
            "`",
            "**",
            "**a",
            "[",
            "[a](",
            "[](x)",
            "\\",
            "\u{e4}*\u{e4}",
            "``",
            "a\\\u{e4}",
        ] {
            let _ = inline(t);
        }
        assert_eq!(text(&inline("a ** b")), "a ** b");
    }

    #[test]
    fn any_text_is_read_and_bounded() {
        let long = "- x\n".repeat(MAX_ROWS + 50);
        assert_eq!(rows(&long).len(), MAX_ROWS);
        let signs = "`*_[]()\\#>-~1. \n\t\u{202e}\u{e4}";
        let chars: Vec<char> = signs.chars().collect();
        // Every short mix of signs, by counting.
        for n in 0..20_000usize {
            let mut k = n;
            let t: String = (0..6)
                .map(|_| {
                    let c = chars[k % chars.len()];
                    k = k / chars.len() + n % 7;
                    c
                })
                .collect();
            rows(&t);
        }
    }
}
