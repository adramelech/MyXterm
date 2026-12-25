//! The help under a setting: its first sentence, the rest behind "More" (usability review 2026-12-25, finding 9: the
//! page showed about 2,500 words at once).

/// Folding saves nothing worth a click below this many characters left out.
const WORTH: usize = 60;

/// Where the first sentence of `help` ends (a byte index), when enough follows it to fold the rest away.
pub(crate) fn first_sentence(help: &str) -> Option<usize> {
    let mut word = 0; // characters since the last space
    let mut chars = help.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let end = i + c.len_utf8();
        let stop = match c {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => {
                let mut rest = help[end..].chars();
                // "z. B. Tabs", "т. е. Вкладки": a one- or two-letter word before the stop is an abbreviation.
                word > 2
                    && rest.next() == Some(' ')
                    && rest.next().is_some_and(|n| !n.is_lowercase())
            }
            _ => false,
        };
        if stop {
            return (help[end..].chars().count() > WORTH).then_some(end);
        }
        word = if c.is_whitespace() || c == '(' {
            0
        } else {
            word + 1
        };
    }
    None
}

/// Whether the help of a setting in `section` may be folded: what a security setting exposes is never behind a click.
pub(crate) fn may_fold(section: &str) -> bool {
    !matches!(section, "Security" | "AI agents") // l10n: not-ui section keys
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAIL: &str =
        " And here is a second sentence that is long enough to be worth folding away.";

    fn first(s: &str) -> Option<String> {
        let all = format!("{s}{TAIL}");
        first_sentence(&all).map(|i| all[..i].to_string())
    }

    #[test]
    fn the_first_sentence_stays() {
        assert_eq!(first("Copies text.").as_deref(), Some("Copies text."));
        assert_eq!(first("Really? Yes.").as_deref(), Some("Really?"));
        assert_eq!(
            first_sentence("复制文本。").map(|_| ()),
            None,
            "nothing follows"
        );
        let zh = format!("复制文本。{}", "字".repeat(80));
        assert_eq!(first_sentence(&zh), Some("复制文本。".len()));
    }

    #[test]
    fn a_dot_inside_a_sentence_is_not_its_end() {
        assert_eq!(
            first("Gilt für z. B. Tabs und .toml-Dateien v1.2 hier.").as_deref(),
            Some("Gilt für z. B. Tabs und .toml-Dateien v1.2 hier.")
        );
        assert_eq!(
            first("Панели, т. е. Вкладки, видны.").as_deref(),
            Some("Панели, т. е. Вкладки, видны.")
        );
        assert_eq!(
            first("Uses e.g. bash here.").as_deref(),
            Some("Uses e.g. bash here.")
        );
    }

    #[test]
    fn short_help_and_security_help_are_whole() {
        assert_eq!(first_sentence("One. Two."), None);
        assert!(!may_fold("Security") && !may_fold("AI agents") && may_fold("Terminal"));
    }
}
