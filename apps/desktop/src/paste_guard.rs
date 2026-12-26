//! The paste guard's decision (TERM-009 / SAFE-101, UI_SPEC §5): which pastes wait for a deliberate Enter.
//!
//! Everywhere: a paste of more than one line, or one carrying hidden or control characters (zero-width, bidi,
//! C0/C1 controls other than tab, CR and LF).
//!
//! On PROD (BUG-021, RC1 S7.03): also any paste with a line break anywhere, including one line that only *ends* in
//! a newline. RC1 trimmed trailing newlines before counting lines, so `rm -rf /tmp/x⏎` was one line and ran without a
//! question. A line break is every character a terminal or a shell may treat as the end of a command line: LF, CR,
//! CR LF, vertical tab, form feed, NEL (U+0085), LINE SEPARATOR (U+2028) and PARAGRAPH SEPARATOR (U+2029). A lone CR
//! counts as a break too (RC1 counted lines with `str::lines`, which doesn't split on it), everywhere, not only on
//! PROD.
//!
//! Every way text reaches a pane goes through [`check`]: ⌘V / Ctrl+Shift+V / Shift+Insert (and so bracketed paste,
//! which is applied after the guard), a paste mirrored to the pane by multi-input (a PROD receiver asks for itself),
//! and any later mouse-button paste. There is no drag-and-drop of text onto a terminal.
//!
//! The card shows what is about to be sent (issue #226): [`preview`] keeps the line breaks and makes them, tabs and
//! hidden characters visible, within fixed bounds. The text is never logged.

/// What a paste carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteCheck {
    /// Lines once trailing breaks are ignored (an empty paste is 0).
    pub lines: usize,
    /// Line breaks anywhere (CR LF counts once).
    pub breaks: usize,
    /// Hidden or control characters (see [`is_hidden`]).
    pub hidden: usize,
}

impl PasteCheck {
    /// Whether this paste waits for Enter on the card. `strict`: the receiving pane is PROD or ADMIN
    /// ([`crate::admin::strict_paste`]): any line break, a trailing one included, waits too.
    pub fn needs_confirm(&self, strict: bool) -> bool {
        self.lines > 1 || self.hidden > 0 || (strict && self.breaks > 0)
    }
}

/// Whether `ch` ends a line for a terminal or shell.
pub fn is_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Characters a paste should never carry silently (SAFE-101 v1.0 subset): C0/C1 controls except tab/CR/LF,
/// zero-width characters and bidirectional overrides.
pub fn is_hidden(ch: char) -> bool {
    (ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
        || matches!(ch, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

pub fn check(text: &str) -> PasteCheck {
    let mut breaks = 0;
    let mut hidden = 0;
    let mut after_cr = false;
    let mut any_text = false;
    for ch in text.chars() {
        if is_hidden(ch) {
            hidden += 1;
        }
        if is_break(ch) {
            // CR LF is one break.
            if !(ch == '\n' && after_cr) {
                breaks += 1;
            }
            after_cr = ch == '\r';
        } else {
            after_cr = false;
            any_text = true;
        }
    }
    // Lines between breaks, ignoring the breaks at the very end: `a\n\nb` is three, `ls\n` one, `\n\n` none.
    let lines = if any_text {
        breaks - trailing_breaks(text) + 1
    } else {
        0
    };
    PasteCheck {
        lines,
        breaks,
        hidden,
    }
}

/// Breaks at the end of `text` (CR LF counts once).
fn trailing_breaks(text: &str) -> usize {
    let mut n = 0;
    let mut chars = text.chars().rev().peekable();
    while let Some(&ch) = chars.peek() {
        if !is_break(ch) {
            break;
        }
        chars.next();
        if ch == '\n' && chars.peek() == Some(&'\r') {
            chars.next();
        }
        n += 1;
    }
    n
}

/// The paste card's preview bounds (issue #226): at most this many lines, and this many characters of each line, are
/// laid out; the rest is counted, never drawn, so a 10 MB paste costs the card no more than a small one.
pub const PREVIEW_LINES: usize = 200;
/// See [`PREVIEW_LINES`].
pub const PREVIEW_LINE_CHARS: usize = 300;

/// A piece of a preview line: text as pasted, or a marker for something that would otherwise be invisible (a line
/// break, a tab, a hidden or control character). Markers are drawn in another colour, so a pasted `↵` never passes
/// for a line break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Mark(String),
}

/// One line of the preview, ending with its line break's marker (none on a last line without a break).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewLine {
    pub parts: Vec<Part>,
    /// Characters of this line left out after [`PREVIEW_LINE_CHARS`].
    pub cut: usize,
}

/// What the paste card shows of the clipboard (issue #226, TERM-009): the text line by line with its line breaks
/// kept and made visible (a trailing newline shows as a final `↵`), hidden characters spelled out. Built once when
/// the card opens; the text itself is never logged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Preview {
    pub lines: Vec<PreviewLine>,
    /// Lines after [`PREVIEW_LINES`], not shown.
    pub more_lines: usize,
}

/// The marker drawn for line break `ch` (`crlf`: a CR followed by LF, shown once).
fn break_mark(ch: char, crlf: bool) -> &'static str {
    match ch {
        '\r' if crlf => "↵",
        '\n' => "↵",
        '\r' => "␍",
        '\u{0B}' => "␋",
        '\u{0C}' => "␌",
        '\u{85}' => "⟨NEL⟩",
        '\u{2028}' => "⟨LS⟩",
        _ => "⟨PS⟩",
    }
}

/// The marker drawn for hidden or control character `ch`: the control pictures for C0 and DEL, the code point
/// otherwise (zero-width, bidi, C1).
fn hidden_mark(ch: char) -> String {
    match ch {
        '\0'..='\u{1F}' => {
            char::from_u32(0x2400 + ch as u32).map_or_else(String::new, String::from)
        }
        '\u{7F}' => "␡".into(),
        _ => format!("⟨U+{:04X}⟩", ch as u32),
    }
}

/// Builds the preview of `text` (see [`Preview`]).
pub fn preview(text: &str) -> Preview {
    let mut out = Preview::default();
    let mut line = PreviewLine::default();
    let mut shown = 0usize; // characters of the current line laid out
    let mut chars = text.chars().peekable();
    // A line in progress has content or is the first one; a text ending in a break has no empty line after it.
    let mut open = false;
    let push_text = |line: &mut PreviewLine, ch: char| match line.parts.last_mut() {
        Some(Part::Text(s)) => s.push(ch),
        _ => line.parts.push(Part::Text(ch.to_string())),
    };
    while let Some(ch) = chars.next() {
        open = true;
        if is_break(ch) {
            let crlf = ch == '\r' && chars.peek() == Some(&'\n');
            if crlf {
                chars.next();
            }
            if out.lines.len() < PREVIEW_LINES {
                line.parts.push(Part::Mark(break_mark(ch, crlf).into()));
                out.lines.push(std::mem::take(&mut line));
            } else {
                out.more_lines += 1;
                line = PreviewLine::default();
            }
            shown = 0;
            open = false;
            continue;
        }
        if out.lines.len() >= PREVIEW_LINES {
            continue;
        }
        if shown >= PREVIEW_LINE_CHARS {
            line.cut += 1;
            continue;
        }
        shown += 1;
        if ch == '\t' {
            line.parts.push(Part::Mark("⇥".into()));
        } else if is_hidden(ch) {
            line.parts.push(Part::Mark(hidden_mark(ch)));
        } else {
            push_text(&mut line, ch);
        }
    }
    if open {
        if out.lines.len() < PREVIEW_LINES {
            out.lines.push(line);
        } else {
            out.more_lines += 1;
        }
    }
    out
}

/// The preview box on the paste card (issue #226): the terminal font, one row per line with its number, markers
/// in the accent colour, scrolling inside a box of bounded height (the card never grows past it, and an overlay
/// never resizes the terminal). Lines and characters past the bounds are counted below the text.
/// Issue #302: the most lines the paste card lets the user edit, and the longest line. A longer paste is pasted or
/// cancelled as it is (editing it belongs in an editor).
pub const EDIT_MAX_LINES: usize = 100;
pub const EDIT_MAX_CHARS: usize = 2000;

/// The paste split into lines the card can edit, and whether it ends with a line break: only for text whose breaks
/// are all LF or CR LF and that has no hidden or control characters (the card's fields would drop or hide them), at
/// most [`EDIT_MAX_LINES`] lines of [`EDIT_MAX_CHARS`] characters. `None`: not editable.
pub fn editable_lines(text: &str) -> Option<(Vec<String>, bool)> {
    let text = text.replace("\r\n", "\n");
    if check(&text).hidden > 0
        || text
            .chars()
            .any(|ch| ch != '\n' && (is_break(ch) || ch.is_control()))
    {
        return None;
    }
    let trailing = text.ends_with('\n');
    let body = text.strip_suffix('\n').unwrap_or(&text);
    let lines: Vec<String> = body.split('\n').map(str::to_string).collect();
    if lines.len() > EDIT_MAX_LINES || lines.iter().any(|l| l.chars().count() > EDIT_MAX_CHARS) {
        return None;
    }
    Some((lines, trailing))
}

/// The edited lines back into one paste, with the trailing break the original had.
pub fn join_edited(lines: &[String], trailing: bool) -> String {
    let mut text = lines.join("\n");
    if trailing && !text.is_empty() {
        text.push('\n');
    }
    text
}

pub(crate) fn preview_element(p: &Preview) -> gpui::AnyElement {
    use crate::theme::{self, c, color, size};
    use gpui::{
        HighlightStyle, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
        StyledText, div, px,
    };
    let mark = HighlightStyle {
        color: Some(c(color::ACCENT)),
        ..HighlightStyle::default()
    };
    let mut list = div()
        .id("paste-preview")
        .debug_selector(|| "paste-preview".into())
        .max_h(px(200.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .p_2()
        .rounded(px(4.0))
        .bg(c(color::APP))
        .border_1()
        .border_color(c(color::BORDER))
        .font_family(theme::MONO_FONT)
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT));
    let width = (p.lines.len() + p.more_lines).to_string().len();
    for (i, line) in p.lines.iter().enumerate() {
        let mut text = String::new();
        let mut marks = Vec::new();
        for part in &line.parts {
            match part {
                Part::Text(t) => text.push_str(t),
                Part::Mark(m) => {
                    let at = text.len();
                    text.push_str(m);
                    marks.push((at..text.len(), mark));
                }
            }
        }
        if line.cut > 0 {
            let at = text.len();
            text.push(' ');
            text.push_str(&myxterm_l10n::trn!(
                n = line.cut,
                one = "\u{2026} {n} more character",
                other = "\u{2026} {n} more characters"
            ));
            marks.push((at..text.len(), mark));
        }
        list = list.child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(format!("{:>width$}", i + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(StyledText::new(text).with_highlights(marks)),
                ),
        );
    }
    if p.more_lines > 0 {
        list = list.child(div().pt_1().text_color(c(color::TEXT_TERTIARY)).child(
            myxterm_l10n::trn!(
                n = p.more_lines,
                one = "\u{2026} and {n} more line",
                other = "\u{2026} and {n} more lines"
            ),
        ));
    }
    gpui::IntoElement::into_any_element(crate::page_scroll::block(
        "paste-preview-bar",
        gpui::div().w_full().min_h_0().flex().flex_col(),
        list,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #302: LF and CR LF pastes without hidden characters are editable; other breaks, hidden characters,
    /// tabs and over-long pastes are not; the trailing break is kept on the way back.
    #[test]
    fn only_plain_pastes_are_editable_and_join_back_as_they_were() {
        assert_eq!(
            editable_lines("ls\nrm x\n"),
            Some((vec!["ls".into(), "rm x".into()], true))
        );
        assert_eq!(
            editable_lines("a\r\nb"),
            Some((vec!["a".into(), "b".into()], false))
        );
        for bad in [
            "a\rb",
            "a\u{200B}b\nc",
            "a\tb\nc",
            "a\u{2028}b",
            "x\u{1b}[31m\ny",
        ] {
            assert_eq!(editable_lines(bad), None, "{bad:?}");
        }
        let many = "x\n".repeat(EDIT_MAX_LINES + 1);
        assert_eq!(editable_lines(&many), None);
        let long = "y".repeat(EDIT_MAX_CHARS + 1) + "\nz";
        assert_eq!(editable_lines(&long), None);
        assert_eq!(
            join_edited(&["ls".into(), "rm y".into()], true),
            "ls\nrm y\n"
        );
        assert_eq!(join_edited(&["ls".into()], false), "ls");
        assert_eq!(
            join_edited(&[], true),
            "",
            "nothing left: no lone line break"
        );
    }
    use proptest::prelude::*;

    fn shown(p: &Preview) -> Vec<String> {
        p.lines
            .iter()
            .map(|l| {
                l.parts
                    .iter()
                    .map(|x| match x {
                        Part::Text(s) => s.clone(),
                        Part::Mark(m) => format!("[{m}]"),
                    })
                    .collect()
            })
            .collect()
    }

    /// Issue #226: the card shows the text line by line, line breaks kept and visible, a trailing newline included.
    #[test]
    fn the_preview_keeps_lines_and_shows_the_trailing_newline() {
        assert_eq!(
            shown(&preview("ls -l\nrm -rf /tmp/x\n")),
            ["ls -l[↵]", "rm -rf /tmp/x[↵]"]
        );
        assert_eq!(shown(&preview("a\n\nb")), ["a[↵]", "[↵]", "b"]);
        assert_eq!(shown(&preview("a\r\nb\r")), ["a[↵]", "b[␍]"]);
        assert_eq!(shown(&preview("\n")), ["[↵]"]);
        assert!(preview("").lines.is_empty());
        assert_eq!(shown(&preview("x\u{2028}y")), ["x[⟨LS⟩]", "y"]);
    }

    /// Tabs and hidden characters are spelled out as markers, never passed through invisibly; a pasted "↵" stays
    /// text, so it can't pass for a line break.
    #[test]
    fn the_preview_spells_out_tabs_and_hidden_characters() {
        assert_eq!(
            shown(&preview("a\tb\u{200B}c\u{1B}[0m\u{7F}\u{202E}")),
            ["a[⇥]b[⟨U+200B⟩]c[␛][0m[␡][⟨U+202E⟩]"]
        );
        assert_eq!(preview("x↵").lines[0].parts, [Part::Text("x↵".into())]);
    }

    /// A huge paste lays out a bounded preview and counts the rest.
    #[test]
    fn the_preview_is_bounded() {
        let long = "y".repeat(PREVIEW_LINE_CHARS + 50);
        let p = preview(&long);
        assert_eq!(p.lines.len(), 1);
        assert_eq!(p.lines[0].cut, 50);
        let many = "l\n".repeat(PREVIEW_LINES + 7);
        let p = preview(&many);
        assert_eq!(p.lines.len(), PREVIEW_LINES);
        assert_eq!(p.more_lines, 7);
        let p = preview(&format!("{many}tail"));
        assert_eq!(p.more_lines, 8, "the unterminated last line counts too");
    }

    const BREAKS: [&str; 8] = [
        "\n", "\r", "\r\n", "\u{0B}", "\u{0C}", "\u{85}", "\u{2028}", "\u{2029}",
    ];

    /// BUG-021 (RC1 S7.03): one command ending in a newline is pasted into PROD only after Enter.
    #[test]
    fn one_line_ending_in_a_newline_asks_on_prod() {
        for b in BREAKS {
            let c = check(&format!("rm -rf /tmp/x{b}"));
            assert_eq!(c.lines, 1, "{b:?}");
            assert!(c.needs_confirm(true), "PROD must ask for {b:?}");
        }
        // Not PROD: one line with a plain trailing newline still goes straight in (unchanged behaviour).
        assert!(!check("ls -l\n").needs_confirm(false));
        assert!(!check("ls -l\r\n").needs_confirm(false));
    }

    #[test]
    fn a_plain_word_never_asks() {
        for prod in [false, true] {
            assert!(!check("hostname").needs_confirm(prod));
            assert!(!check("").needs_confirm(prod));
            assert!(!check("echo \tTAB").needs_confirm(prod));
        }
    }

    /// A lone CR separates two commands for a shell: two lines everywhere (RC1 counted one).
    #[test]
    fn a_lone_carriage_return_is_two_lines_everywhere() {
        let c = check("ls\rrm -rf /");
        assert_eq!(c.lines, 2);
        assert!(c.needs_confirm(false));
        let c = check("ls\u{2028}rm -rf /");
        assert_eq!(c.lines, 2);
        assert!(c.needs_confirm(false));
    }

    #[test]
    fn lines_are_counted_like_a_reader_would() {
        assert_eq!(check("a\nb\n").lines, 2);
        assert_eq!(check("a\n\nb").lines, 3);
        assert_eq!(check("a\r\nb\r\n\r\n").lines, 2);
        assert_eq!(check("\n\n").lines, 0);
        assert_eq!(check("\n\n").breaks, 2);
        assert!(
            check("\n").needs_confirm(true),
            "a bare Enter is still an Enter on PROD"
        );
        assert_eq!(check("a\r\nb").breaks, 1);
    }

    /// Every way pasted text reaches a session goes through this guard: `paste_text` (keyboard, menu and the mouse
    /// paste) and `send_paste` (multi-input) check first; `pasted` and the card's Enter are the only other writers. A new paste path (a mouse
    /// button, drag and drop) must call `paste_guard::check` too, or this count changes.
    #[test]
    fn every_paste_path_in_the_terminal_goes_through_the_guard() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert_eq!(
            code.matches("paste_guard::check(").count(),
            3,
            "paste + send_paste + the edited lines re-checked (issue #302 M2)"
        );
        assert_eq!(
            code.matches("self.paste_now(").count(),
            3,
            "send_paste, pasted, mirrored Enter"
        );
        // At once or slowly (TERM-104): one place.
        assert_eq!(code.matches("session.paste(").count(), 0);
        assert_eq!(
            include_str!("slow_paste.rs")
                .matches("session.paste(")
                .count(),
            1
        );
        assert_eq!(
            code.matches("self.pasted(").count(),
            3,
            "paste (no card needed) + card Enter + the card's edited lines (issue #302)"
        );
        // The edited paste only ever sends what the open card holds: no path from outside the card.
        let commit = code
            .split("fn commit_paste_edit(")
            .nth(1)
            .expect("fn commit_paste_edit");
        let commit = commit.split("\n    fn ").next().unwrap_or(commit);
        assert!(commit.contains("let Some(mut p) = self.pending_paste.take() else"));
        assert!(commit.contains("crate::paste_guard::editable_lines(&text).is_none()"));
        // The PROD flag comes from the pane's own session binding (in `paste_from`, which the Paste action and the
        // mouse paste both call).
        assert!(code.contains("fn paste(&mut self"));
        let paste_fn = code
            .split("fn paste_from(&mut self")
            .nth(1)
            .expect("fn paste_from");
        let paste_fn = paste_fn.split("\n    fn ").next().unwrap_or(paste_fn);
        assert!(paste_fn.contains("let prod = self.link.prod();"));
        // Issue #360 M1: the strict rule is PROD or ADMIN, through the one predicate.
        assert!(paste_fn.contains("let strict = crate::admin::strict_paste(prod, admin);"));
        assert!(paste_fn.contains("check.needs_confirm(strict)"));
        // RC1's count trimmed the trailing newline and so never asked for one line ending in Enter.
        assert!(!code.contains("trim_end_matches(['\\n', '\\r']).lines().count()"));
    }

    fn break_strategy() -> impl Strategy<Value = &'static str> {
        prop::sample::select(BREAKS.to_vec())
    }

    fn plain_text() -> impl Strategy<Value = String> {
        // Printable text without any break or hidden character.
        "[a-zA-Z0-9 ./_|;&$-]{0,40}"
    }

    proptest! {
        /// Shown plus counted lines always equal the guard's count of lines and breaks; nothing panics.
        #[test]
        fn preview_lines_agree_with_the_check(t in any::<String>()) {
            let p = preview(&t);
            let c = check(&t);
            let total = p.lines.len() + p.more_lines;
            // One line per break, plus a last line without a break when text follows the last break.
            let last = usize::from(!t.is_empty() && !t.ends_with(is_break));
            prop_assert_eq!(total, c.breaks + last);
            prop_assert!(p.lines.iter().all(|l| l.parts.len() <= PREVIEW_LINE_CHARS + 1));
        }

        /// Any text that contains a line break, in any position and of any kind, asks on PROD.
        #[test]
        fn any_break_anywhere_asks_on_prod(
            before in plain_text(),
            b in break_strategy(),
            after in plain_text(),
        ) {
            let text = format!("{before}{b}{after}");
            prop_assert!(check(&text).needs_confirm(true), "{:?}", text);
        }

        /// Two non-empty commands separated by any break ask everywhere.
        #[test]
        fn two_commands_ask_everywhere(
            a in "[a-z]{1,10}",
            b in break_strategy(),
            c in "[a-z]{1,10}",
            tail in prop::option::of(break_strategy()),
        ) {
            let text = format!("{a}{b}{c}{}", tail.unwrap_or(""));
            let r = check(&text);
            prop_assert_eq!(r.lines, 2);
            prop_assert!(r.needs_confirm(false));
            prop_assert!(r.needs_confirm(true));
        }

        /// Text without breaks or hidden characters never asks, PROD or not.
        #[test]
        fn plain_text_never_asks(t in plain_text()) {
            let r = check(&t);
            prop_assert_eq!(r.breaks, 0);
            prop_assert!(!r.needs_confirm(true));
        }

        /// Whatever the input, the counts are consistent and nothing panics.
        #[test]
        fn never_panics_and_counts_agree(t in any::<String>()) {
            let r = check(&t);
            prop_assert!(r.lines <= r.breaks + 1);
            prop_assert_eq!(r.breaks > 0, t.chars().any(is_break));
            if r.breaks > 0 {
                prop_assert!(r.needs_confirm(true));
            }
        }
    }
}
