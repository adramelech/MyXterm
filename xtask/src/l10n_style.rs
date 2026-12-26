//! Style checks of `cargo xtask l10n check` beyond what the build needs (APP-111, review `FABLE_UI_I18N_2026-12-17`
//! section 6 and the button-glossary item). Pure functions over plain data, so each is tested on small inline catalogs.
//!
//! - zh-CN punctuation (error level, `--strict`): no ASCII `, . : ; ? ! ( )` right after a Han character; no 「」.
//! - zh-CN spacing (warning): one space between Han and a Latin letter or digit.
//! - Button glossary, all languages (error level, `--strict`): one translation per core verb.
//! - Length (warning, a count per language): a button or menu item over 160 % of the English and over 12 characters.

use std::collections::BTreeMap;

/// One catalog entry joined with its source message.
pub struct Entry<'a> {
    pub hex: &'a str,
    pub kind: &'a str,
    pub ctx: &'a str,
    /// The English text (for a plural message, its `other` form).
    pub src: &'a str,
    /// Every translated form of the entry.
    pub tgts: Vec<String>,
    /// The catalog entry has a `comment`, which is where a translator explains a deviation.
    pub has_comment: bool,
}

/// The core button verbs: one translation per language, whatever the `ctx`.
pub const CORE_VERBS: [&str; 13] = [
    "Save",
    "Cancel",
    "Delete",
    "Close",
    "Connect",
    "Disconnect",
    "Overwrite",
    "Skip",
    "Rename",
    "Copy",
    "Paste",
    "OK",
    "Open",
];

/// The keyword lists a search matches against (`ctx` "setting search words", "palette search words"): never shown, so
/// Latin words and ASCII commas are the point.
pub fn is_search_words(ctx: &str) -> bool {
    ctx.ends_with("search words")
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{2A6DF}')
}

/// The text with every `{placeholder}` replaced by one NUL, which is neither Han nor Latin: a boundary there is ignored.
fn without_placeholders(t: &str) -> Vec<char> {
    let mut out = Vec::new();
    let mut in_ph = false;
    for c in t.chars() {
        match c {
            '{' => in_ph = true,
            '}' if in_ph => {
                in_ph = false;
                out.push('\0');
            }
            _ if !in_ph => out.push(c),
            _ => {}
        }
    }
    out
}

/// What is wrong with one zh-CN text. `punct` and `quotes` are errors; `spacing` is a warning.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Zh {
    pub punct: Vec<String>,
    pub quotes: Vec<String>,
    pub spacing: Vec<String>,
}

/// zh-CN rules for one text. `search_words`: the text is a keyword list, exempt from punctuation and spacing.
pub fn zh_problems(text: &str, search_words: bool) -> Zh {
    let mut z = Zh::default();
    for q in ['\u{300C}', '\u{300D}', '\u{300E}', '\u{300F}'] {
        if text.contains(q) {
            z.quotes.push(format!(
                "{q} is Traditional/Japanese style: use \u{201C} \u{201D} (\u{2018} \u{2019} inside)"
            ));
            break;
        }
    }
    if search_words {
        return z;
    }
    let cs = without_placeholders(text);
    for (i, &c) in cs.iter().enumerate() {
        let prev = i.checked_sub(1).map(|j| cs[j]);
        if let Some(p) = prev
            && is_han(p)
            && matches!(c, ',' | '.' | ':' | ';' | '?' | '!' | '(' | ')')
        {
            // `...` is the ellipsis check's business (an added or dropped one), not punctuation; a dot that starts a
            // file name or extension (`文件.txt`) is part of a Latin token.
            let dots = c == '.'
                && (cs.get(i + 1) == Some(&'.')
                    || cs.get(i + 1).is_some_and(|n| n.is_ascii_alphanumeric()));
            if !dots {
                let full = match c {
                    ',' => '\u{FF0C}',
                    '.' => '\u{3002}',
                    ':' => '\u{FF1A}',
                    ';' => '\u{FF1B}',
                    '?' => '\u{FF1F}',
                    '!' => '\u{FF01}',
                    '(' => '\u{FF08}',
                    _ => '\u{FF09}',
                };
                z.punct.push(format!("ASCII {c:?} after {p:?}: use {full}"));
            }
        }
        // Spacing: Han directly next to a Latin letter or digit, either way round.
        if let Some(p) = prev {
            let latin = |x: char| x.is_ascii_alphanumeric();
            if (is_han(p) && latin(c)) || (latin(p) && is_han(c)) {
                z.spacing.push(format!("no space between {p:?} and {c:?}"));
            }
        }
    }
    z
}

/// Button glossary: the entries of one language whose English is a core verb must agree, whatever their kind: most
/// buttons are ordinary text, and only those on a safety surface have the kind `button`.
/// The majority translation is the term; each entry that differs and has no `comment` is reported.
pub fn glossary_problems(entries: &[Entry<'_>]) -> Vec<String> {
    let mut by_verb: BTreeMap<&str, Vec<&Entry<'_>>> = BTreeMap::new();
    for e in entries {
        if CORE_VERBS.contains(&e.src) && e.tgts.len() == 1 {
            by_verb.entry(e.src).or_default().push(e);
        }
    }
    let mut out = Vec::new();
    for (verb, es) in by_verb {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for e in &es {
            *counts.entry(e.tgts[0].as_str()).or_default() += 1;
        }
        if counts.len() < 2 {
            continue;
        }
        // The most used translation; on a tie the first in sort order, so the report is stable.
        let term = counts
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(t, _)| *t)
            .unwrap_or("");
        for e in es {
            if e.tgts[0] != term && !e.has_comment {
                out.push(format!(
                    "[msg.{}] button {verb:?} (ctx {:?}) says {:?}, the other buttons say {term:?}: use it, or add a `comment` saying why not",
                    e.hex, e.ctx, e.tgts[0]
                ));
            }
        }
    }
    out
}

/// A button, or a menu item (a `ctx` that names a menu, not a menu title).
fn is_short_label(e: &Entry<'_>) -> bool {
    e.kind == "button" || (e.ctx.contains("menu") && !e.ctx.contains("title"))
}

/// Length warning: the entries of one language whose label is over 160 % of the English and over 12 characters.
pub fn length_warnings(entries: &[Entry<'_>]) -> Vec<String> {
    let mut out = Vec::new();
    for e in entries.iter().filter(|e| is_short_label(e)) {
        let en = e.src.chars().count();
        for t in &e.tgts {
            let n = t.chars().count();
            if n > 12 && n * 10 > en * 16 {
                out.push(format!("[msg.{}] {:?} ({n} chars, English {en})", e.hex, t));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry<'a>(hex: &'a str, kind: &'a str, ctx: &'a str, src: &'a str, tgt: &str) -> Entry<'a> {
        Entry {
            hex,
            kind,
            ctx,
            src,
            tgts: vec![tgt.to_string()],
            has_comment: false,
        }
    }

    #[test]
    fn zh_ascii_punctuation_after_han() {
        for bad in [
            "连接失败,请重试",
            "已保存.",
            "确认删除?",
            "关闭会话(PROD)",
            "注意:不可撤销",
        ] {
            assert!(!zh_problems(bad, false).punct.is_empty(), "{bad}");
        }
        for ok in [
            "连接失败，请重试",
            "已保存。",
            "关闭会话（PROD）",
            // Latin before the mark, an ellipsis, a file name, a placeholder.
            "Enter: 登录",
            "加载中...",
            "打开 notes.txt",
            "打开 config.toml",
            "共 {n} 个文件.",
            "已连接 (3)",
        ] {
            let z = zh_problems(ok, false);
            // "共 {n} 个文件." ends with a dot after Han: that one is an error; the rest are clean.
            if ok.ends_with("文件.") {
                assert_eq!(z.punct.len(), 1);
            } else {
                assert!(z.punct.is_empty(), "{ok}: {:?}", z.punct);
            }
        }
        // A placeholder between Han and the mark hides the Han.
        assert!(zh_problems("连接 {host}.", false).punct.is_empty());
    }

    #[test]
    fn zh_search_words_are_exempt_from_punctuation_and_spacing_only() {
        let t = "日志, 记录, log, record, 「引号」";
        assert!(zh_problems(t, true).punct.is_empty());
        assert!(zh_problems(t, true).spacing.is_empty());
        assert!(!zh_problems(t, true).quotes.is_empty());
        assert!(!zh_problems(t, false).punct.is_empty());
    }

    #[test]
    fn zh_quotes() {
        assert!(!zh_problems("关闭「{host}」？", false).quotes.is_empty());
        assert!(
            zh_problems("关闭\u{201C}{host}\u{201D}？", false)
                .quotes
                .is_empty()
        );
    }

    #[test]
    fn zh_spacing_both_directions_and_placeholders() {
        assert_eq!(zh_problems("连接到PROD会话", false).spacing.len(), 2);
        assert_eq!(zh_problems("共3个文件", false).spacing.len(), 2);
        assert!(zh_problems("连接到 PROD 会话", false).spacing.is_empty());
        assert!(zh_problems("共 3 个文件", false).spacing.is_empty());
        // Next to a placeholder: ignored, with or without a space.
        assert!(zh_problems("{n}个文件", false).spacing.is_empty());
        assert!(zh_problems("在{host}上", false).spacing.is_empty());
        // Full-width punctuation needs no space.
        assert!(zh_problems("SSH：已连接", false).spacing.is_empty());
    }

    #[test]
    fn glossary_wants_one_translation_per_core_verb() {
        let es = [
            entry("1", "button", "close sheet", "Close", "Cerrar"),
            entry("2", "button", "files card", "Close", "Cerrar"),
            entry("3", "button", "about", "Close", "Salir"),
            entry("4", "button", "x", "Save", "Guardar"),
            // Not a core verb: free.
            entry("5", "button", "x", "Reconnect", "A"),
            entry("6", "button", "y", "Reconnect", "B"),
            // An ordinary button (kind `plain`) counts too.
            entry("7", "plain", "z", "Close", "Fin"),
        ];
        let p = glossary_problems(&es);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].starts_with("[msg.3]") && p[0].contains("Salir") && p[0].contains("Cerrar"));
        assert!(p[1].starts_with("[msg.7]") && p[1].contains("Fin"));
    }

    #[test]
    fn glossary_accepts_a_comment_and_a_tie_is_stable() {
        let mut a = [
            entry("1", "button", "a", "Open", "Abrir"),
            entry("2", "button", "b", "Open", "Mostrar"),
        ];
        // A tie: the term is the first in sort order ("Abrir"), so [msg.2] is the one reported.
        let p = glossary_problems(&a);
        assert_eq!(p.len(), 1);
        assert!(p[0].starts_with("[msg.2]"));
        a[1].has_comment = true;
        assert!(glossary_problems(&a).is_empty());
    }

    #[test]
    fn length_warning_needs_both_ratio_and_twelve_chars() {
        let es = [
            // 18 chars vs English 4: warns.
            entry("1", "button", "a", "Save", "Guardar y cerrar ya"),
            // Over 160 % but 12 chars or fewer: fine.
            entry("2", "button", "b", "OK", "Aceptar"),
            // Over 12 chars but 150 %: fine.
            entry("3", "button", "c", "Reconnect now", "Reconectar ahora"),
            // A menu item counts; a menu title and plain text do not.
            entry("4", "plain", "tab menu", "Copy", "Copiar al portapapeles"),
            entry("5", "plain", "menu title", "Edit", "Editar el documento"),
            entry("6", "plain", "list", "Edit", "Editar el documento"),
        ];
        let w = length_warnings(&es);
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].starts_with("[msg.1]") && w[1].starts_with("[msg.4]"));
    }
}
