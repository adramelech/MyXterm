//! The release notes signed into `latest.json` (BUG-063), from `CHANGELOG.md`.
//!
//! The app shows them inline in the update card as untrusted plain text (at most 80 lines, never rendered as
//! markup), so they are turned into short plain text here: the `## [<version>]` section when the release has one, else
//! the `## [Unreleased]` section (introduced by a line saying so), one line per entry: an entry's bold title, or its
//! first sentence, cut at [`ENTRY_MAX`] characters. Markdown emphasis, code marks, links and anything between `<`
//! and `>` are dropped; control, bidirectional and zero-width characters are removed. Bounded by [`MAX_LINES`] and
//! [`MAX_BYTES`]; whatever does not fit is counted in a last line pointing to the release page.

/// Lines of notes (the app shows up to 80; headings and blank lines count).
pub const MAX_LINES: usize = 60;
/// Bytes of notes (the metadata allows 16 KB).
pub const MAX_BYTES: usize = 8 * 1024;
/// Characters per entry line.
pub const ENTRY_MAX: usize = 200;

/// The first line of notes taken from the Unreleased section.
pub const UNRELEASED_INTRO: &str = "Changes not yet in a stable release:";

/// The notes for `version` from `changelog`, or `None` when it has neither a section for that version nor an
/// Unreleased section with entries.
pub fn from_changelog(changelog: &str, version: &str) -> Option<String> {
    let own = section(changelog, |h| {
        let h = h.trim_start_matches('[');
        let h = h.strip_prefix('v').unwrap_or(h);
        h.strip_prefix(version)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([']', ' ']))
    });
    if let Some(body) = own
        && let Some(text) = render(body, None)
    {
        return Some(text);
    }
    let unreleased = section(changelog, |h| {
        h.trim_start_matches('[')
            .to_ascii_lowercase()
            .starts_with("unreleased")
    })?;
    render(unreleased, Some(UNRELEASED_INTRO))
}

/// The body of the first `## ` section whose heading matches.
fn section(text: &str, matches: impl Fn(&str) -> bool) -> Option<&str> {
    let mut start = None;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let heading = line.trim_end().strip_prefix("## ");
        match (start, heading) {
            (None, Some(h)) if matches(h.trim()) => start = Some(pos + line.len()),
            (Some(s), Some(_)) => return Some(&text[s..pos]),
            _ => {}
        }
        pos += line.len();
    }
    start.map(|s| &text[s..])
}

/// One section as bounded plain text; `None` when it has no entries.
fn render(body: &str, intro: Option<&str>) -> Option<String> {
    let mut lines: Vec<String> = intro.map(str::to_string).into_iter().collect();
    let mut entries = 0;
    let mut seen = std::collections::HashSet::new();
    let mut pending_heading: Option<String> = None;
    for raw in body.lines() {
        if let Some(h) = raw.strip_prefix("### ") {
            pending_heading = Some(format!("{}:", clean(h)));
        } else if let Some(item) = raw.strip_prefix("- ").or_else(|| raw.strip_prefix("* ")) {
            let text = entry(item);
            if text.is_empty() || !seen.insert(text.clone()) {
                continue;
            }
            if let Some(h) = pending_heading.take() {
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push(h);
            }
            lines.push(format!("- {text}"));
            entries += 1;
        }
        // Continuation lines, nested items, prose and tables are left to the release page.
    }
    if entries == 0 {
        return None;
    }
    Some(bound(lines))
}

/// Keeps whole lines within [`MAX_LINES`] and [`MAX_BYTES`], then says how many entries were left out.
fn bound(lines: Vec<String>) -> String {
    let total_entries = lines.iter().filter(|l| l.starts_with("- ")).count();
    let mut out = String::new();
    let mut kept_entries = 0;
    // Room for the closing line.
    let budget = MAX_BYTES - 100;
    for (kept_lines, l) in lines.iter().enumerate() {
        if kept_lines + 2 > MAX_LINES || out.len() + l.len() + 1 > budget {
            break;
        }
        out.push_str(l);
        out.push('\n');
        if l.starts_with("- ") {
            kept_entries += 1;
        }
    }
    let left = total_entries - kept_entries;
    if left > 0 {
        out.push_str(&format!(
            "\nAnd {left} more {} on the release page.\n",
            if left == 1 { "change" } else { "changes" }
        ));
    }
    out.trim_end().to_string()
}

/// One changelog entry as a short line: its bold title if it starts with one, else its first sentence.
fn entry(item: &str) -> String {
    let item = item.trim();
    let summary = match item.strip_prefix("**").and_then(|r| r.split_once("**")) {
        Some((title, _)) => title.to_string(),
        None => first_sentence(item).to_string(),
    };
    shorten(&clean(&summary), ENTRY_MAX)
}

fn first_sentence(s: &str) -> &str {
    let mut prev = ' ';
    for (i, ch) in s.char_indices() {
        if prev == '.' && ch == ' ' {
            return &s[..i - 1];
        }
        prev = ch;
    }
    s.trim_end_matches('.')
}

/// Markdown to plain text: links keep their text, emphasis and code marks go, `<…>` goes, and characters the update
/// metadata refuses (control, bidirectional, zero-width) are dropped; whitespace runs become one space.
fn clean(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        let next = b.get(i + 1).copied();
        match b[i] {
            '*' | '`' | '[' => {}
            // Emphasis underscores sit at a word's edge; `snake_case` keeps its own.
            '_' if out.is_empty()
                || out.ends_with(' ')
                || next.is_none_or(|n| n.is_whitespace() || n.is_ascii_punctuation()) => {}
            '!' if next == Some('[') => {}
            ']' => {
                // `[text](url)`: the URL goes.
                if next == Some('(')
                    && let Some(end) = b[i + 1..].iter().position(|&x| x == ')')
                {
                    i += 1 + end;
                }
            }
            '<' => {
                if let Some(end) = b[i..].iter().position(|&x| x == '>') {
                    i += end;
                }
            }
            c if c.is_control() || refused(c) => out.push(' '),
            c => out.push(c),
        }
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn refused(c: char) -> bool {
    matches!(c,
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

/// At most `max` characters, cut at a word boundary with "…".
fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max - 1).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > max / 2 => &cut[..i],
        _ => &cut[..],
    };
    format!("{}…", cut.trim_end_matches([',', ';', ':', ' ']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_update::metadata;

    const LOG: &str = "# Changelog\n\nIntro.\n\n## [Unreleased]\n\n### Fixed\n- **Update checks say what happened (BUG-059)**: long text with `code` and [a link](https://example.com/x).\n- Plain entry with a first sentence. And a second one.\n  continuation line\n\n### Added\n- New *thing* <b>here</b>.\n\n## [0.1.0-rc.5] - 2026-12-04\n\n### Fixed\n- **RDP sign-in card**: Tab moves.\n\n## [0.1.0-rc.4] - 2026-12-04\n\n### Fixed\n- Older.\n";

    #[test]
    fn a_release_with_its_own_section_gets_exactly_that_section() {
        let n = from_changelog(LOG, "0.1.0-rc.5").expect("notes");
        assert_eq!(n, "Fixed:\n- RDP sign-in card");
        assert_eq!(
            from_changelog(LOG, "0.1.0-rc.4").as_deref(),
            Some("Fixed:\n- Older")
        );
    }

    #[test]
    fn otherwise_the_unreleased_section_in_plain_text() {
        let n = from_changelog(LOG, "0.1.0-rc.6").expect("notes");
        assert_eq!(
            n,
            "Changes not yet in a stable release:\n\nFixed:\n- Update checks say what happened (BUG-059)\n- Plain entry with a first sentence\n\nAdded:\n- New thing here"
        );
        // What the app accepts.
        assert_eq!(
            metadata::plain_text(&n, metadata::NOTES_MAX).as_deref(),
            Ok(n.as_str())
        );
        assert!(!n.contains(['<', '>', '`', '*', '[', ']']));
        assert_eq!(
            from_changelog("# Changelog\n\n## [Unreleased]\n\n", "1.0.0"),
            None
        );
        assert_eq!(from_changelog("no sections", "1.0.0"), None);
    }

    #[test]
    fn markup_and_invisible_characters_never_reach_the_notes() {
        assert_eq!(clean("a [b](https://x/y) c"), "a b c");
        assert_eq!(
            clean("snake_case and **bold** `x`"),
            "snake_case and bold x"
        );
        assert_eq!(clean("ok\u{202e}evil\u{200b}\u{7} [x]"), "ok evil x");
        assert_eq!(clean("![img](u) <b>t</b>"), "img t");
    }

    #[test]
    fn long_sections_are_bounded_and_counted() {
        let mut log = String::from("## [Unreleased]\n### Fixed\n");
        for i in 0..500 {
            log.push_str(&format!("- Entry {i} {}\n", "word ".repeat(80)));
        }
        let n = from_changelog(&log, "9.9.9").expect("notes");
        assert!(n.len() <= MAX_BYTES, "{}", n.len());
        assert!(n.lines().count() <= MAX_LINES + 1);
        assert!(n.lines().all(|l| l.chars().count() <= ENTRY_MAX + 2));
        let shown = n.lines().filter(|l| l.starts_with("- ")).count();
        assert!(n.ends_with(&format!(
            "And {} more changes on the release page.",
            500 - shown
        )));
        assert!(metadata::plain_text(&n, metadata::NOTES_MAX).is_ok());
    }

    /// The real changelog yields notes the app accepts.
    #[test]
    fn the_repository_changelog_gives_valid_notes() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../CHANGELOG.md"))
            .expect("CHANGELOG.md");
        let valid = |n: &str| {
            assert!(n.len() <= MAX_BYTES && n.lines().count() <= MAX_LINES + 1);
            assert_eq!(
                metadata::plain_text(n, metadata::NOTES_MAX).as_deref(),
                Ok(n)
            );
        };
        // The first stable release has its own section, never its release candidates' or the Unreleased one.
        let n = from_changelog(&text, "0.1.0").expect("notes for 0.1.0");
        assert!(!n.starts_with(UNRELEASED_INTRO));
        assert_ne!(
            from_changelog(&text, "0.1.0-rc.5").as_deref(),
            Some(n.as_str())
        );
        valid(&n);
        // A version without a section gets the Unreleased entries, if there are any yet.
        if let Some(n) = from_changelog(&text, "0.1.1-rc.99") {
            assert!(n.starts_with(UNRELEASED_INTRO));
            valid(&n);
        }
    }
}
