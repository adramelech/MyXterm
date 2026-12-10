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
    /// Whether this paste waits for Enter on the card. `prod`: the receiving pane is a PROD session.
    pub fn needs_confirm(&self, prod: bool) -> bool {
        self.lines > 1 || self.hidden > 0 || (prod && self.breaks > 0)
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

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
            2,
            "paste + send_paste"
        );
        assert_eq!(
            code.matches("session.paste_with_readline_redraw(").count(),
            1,
            "all paste paths converge on paste_to_session"
        );
        assert_eq!(
            code.matches("self.paste_to_session(").count(),
            3,
            "send_paste, pasted, mirrored Enter"
        );
        assert_eq!(
            code.matches("self.pasted(").count(),
            2,
            "paste (no card needed) + card Enter"
        );
        // The PROD flag comes from the pane's own session binding (in `paste_text`, which the Paste action and the
        // mouse paste both call).
        assert!(code.contains("fn paste(&mut self"));
        let paste_fn = code
            .split("fn paste_text(&mut self")
            .nth(1)
            .expect("fn paste_text");
        let paste_fn = paste_fn.split("\n    fn ").next().unwrap_or(paste_fn);
        assert!(paste_fn.contains("let prod = self.link.prod();"));
        assert!(paste_fn.contains("check.needs_confirm(prod)"));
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
