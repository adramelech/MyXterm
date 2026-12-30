//! The app side of UI translations (APP-111, issue #305; design `docs/design/UI_I18N.md` and its review outcome).
//!
//! - **Start-up** (M11, M13): [`install_at_start`] picks the language once, in the GUI path of `main()` only, before
//!   the first frame. Tests, the CLI paths and every helper process never call it, so they are English.
//! - **Settings › Appearance › Language** (M12): hidden while fewer than two languages are offered; a change applies
//!   at the next start (a confirmation being read never changes its words).
//! - **Modal safety surfaces** (M7): [`original_block`] draws the English original under an unreviewed draft.
//! - **Static text handed to GPUI** goes in as `SharedString::new_static(tr!(…))`, never `SharedString::from` (review
//!   M5: that copies text longer than 23 bytes, which a Cyrillic or Chinese label always is; `cargo xtask l10n check`).
//! - **Composition** that must not be English grammar: sentences and lists ([`sentences`], [`and_list`]).

use gpui::{FontWeight, InteractiveElement, ParentElement, Styled, div, px};
use myxterm_l10n::{CatalogInfo, Lang};

use crate::theme::{self, c, color, size};

/// Picks and installs the UI language: `MYXTERM_LANG`, then the setting, then the OS list (only a natively reviewed
/// language follows the OS), else English.
pub(crate) fn install_at_start() -> Lang {
    let env = std::env::var("MYXTERM_LANG").ok();
    let setting = crate::app_settings::saved_ui_language();
    let os = crate::platform::preferred_languages();
    let lang = myxterm_l10n::choose(env.as_deref(), &setting, &os, myxterm_l10n::catalog);
    myxterm_l10n::install(lang);
    lang
}

/// The languages offered in Settings, English first.
pub(crate) fn offered(info: impl Fn(Lang) -> CatalogInfo) -> Vec<Lang> {
    Lang::SHIPPED
        .into_iter()
        .filter(|l| *l == Lang::En || info(*l).offered)
        .collect()
}

/// M12: the Language row is shown only when there is something to choose: at least two languages offered.
pub(crate) fn row_shown(info: impl Fn(Lang) -> CatalogInfo) -> bool {
    offered(info).len() >= 2
}

/// One choice of the Language row: the value stored in `settings.toml` (empty = follow the system) and its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Choice {
    pub code: &'static str,
    pub label: String,
}

/// The Language row's choices: "System (…)" with what the system choice resolves to, then every offered language by
/// its own name; a language no native reader approved yet says so.
pub(crate) fn choices(os: &[String], info: impl Fn(Lang) -> CatalogInfo + Copy) -> Vec<Choice> {
    let system = myxterm_l10n::choose(None, "", os, info);
    let mut out = vec![Choice {
        code: "",
        label: tr!("System ({language})", language = system.autonym()),
    }];
    for l in offered(info) {
        out.push(Choice {
            code: l.code(),
            label: if info(l).approved {
                l.autonym().to_string()
            } else {
                tr!("{language} (not reviewed yet)", language = l.autonym())
            },
        });
    }
    out
}

/// The choices of this process, made once (the catalogs and the OS list do not change while it runs) and kept, so
/// the segment control can take `&'static str` labels.
pub(crate) fn choices_here() -> &'static [Choice] {
    static CHOICES: std::sync::OnceLock<Vec<Choice>> = std::sync::OnceLock::new();
    CHOICES.get_or_init(|| choices(system_languages(), myxterm_l10n::catalog))
}

/// The OS language list, asked once per run. In tests only what a test names: a developer's own list must not decide
/// whether a toast is on screen.
pub(crate) fn system_languages() -> &'static [String] {
    static OS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    OS.get_or_init(|| {
        if cfg!(test) {
            std::env::var("MYXTERM_TEST_OS_LANG").into_iter().collect()
        } else {
            crate::platform::preferred_languages()
        }
    })
}

/// The language the next start will have with `setting` stored, when it is not the one running now.
pub(crate) fn pending(setting: &str) -> Option<Lang> {
    let env = std::env::var("MYXTERM_LANG").ok();
    let next = myxterm_l10n::choose(
        env.as_deref(),
        setting,
        system_languages(),
        myxterm_l10n::catalog,
    );
    (next != myxterm_l10n::current()).then_some(next)
}

/// The one-time offer of M13: the OS asks for a language that MyXterm has as an unreviewed draft, and the app runs in
/// English. `None` once answered, or when there is nothing to offer.
pub(crate) fn draft_offer(
    os: &[String],
    running: Lang,
    info: impl Fn(Lang) -> CatalogInfo,
    answered: bool,
) -> Option<Lang> {
    if answered || running != Lang::En {
        return None;
    }
    let wanted = os.iter().find_map(|t| myxterm_l10n::parse_tag(t))?;
    let i = info(wanted);
    (wanted != Lang::En && i.offered && !i.approved).then_some(wanted)
}

/// Two sentences, one after the other ("A. B." in English; no space between them in Chinese).
pub(crate) fn sentences(first: &str, second: &str) -> String {
    tr!(
        ctx = "two sentences",
        note = "Two whole sentences one after the other. English separates them with one space.",
        "{first} {second}",
        first = first,
        second = second
    )
}

/// A list in running text: "A", "A and B", "A, B and C" (each language's separator and conjunction from its catalog).
pub(crate) fn and_list(mut parts: Vec<String>) -> String {
    let Some(last) = parts.pop() else {
        return String::new();
    };
    let mut it = parts.into_iter();
    let Some(first) = it.next() else {
        return last;
    };
    let head = it.fold(first, |acc, p| {
        tr!(
            ctx = "list",
            note = "Joins items of a list that ends with \"and\": all but the last pair.",
            "{list}, {item}",
            list = acc,
            item = p
        )
    });
    tr!(
        ctx = "list",
        note = "Joins the last item of a list.",
        "{list} and {item}",
        list = head,
        item = last
    )
}

/// Under an unreviewed draft on a modal safety surface (review M7): one caption line, then the English original in the
/// same size and colour as the draft above it. Bounded in height so the surface's buttons stay on screen.
pub(crate) fn original_block(title: Option<String>, lines: Vec<String>) -> gpui::Div {
    div()
        .debug_selector(|| "l10n-original".into())
        .flex()
        .flex_col()
        .gap_1()
        .pt_1()
        .border_t_1()
        .border_color(c(color::SEPARATOR))
        .child(
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_TERTIARY))
                .child(myxterm_l10n::DRAFT_CAPTION),
        )
        .children(title.map(|t| div().font_weight(FontWeight::SEMIBOLD).child(t)))
        .children(
            lines
                .into_iter()
                .filter(|l| !l.is_empty())
                .enumerate()
                .map(|(i, l)| {
                    div()
                        .debug_selector(|| format!("l10n-original-line-{i}"))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(l)
                }),
        )
        .text_color(c(color::TEXT))
        .font_family(theme::UI_FONT)
}

use myxterm_l10n::tr;

#[cfg(test)]
mod tests {
    use super::*;

    fn info(
        offered: &'static [Lang],
        approved: &'static [Lang],
    ) -> impl Fn(Lang) -> CatalogInfo + Copy {
        move |l| CatalogInfo {
            offered: l == Lang::En || offered.contains(&l),
            approved: l == Lang::En || approved.contains(&l),
            entries: 0,
        }
    }

    /// M12: no Language row while English is the only language offered (as in 0.1.4's first builds).
    #[test]
    fn the_language_row_needs_two_languages() {
        assert!(!row_shown(info(&[], &[])));
        assert!(row_shown(info(&[Lang::Ru], &[])));
        // The catalogs built into this binary: since 0.1.4 the seven drafts are offered, so the row is shown.
        assert_eq!(
            row_shown(myxterm_l10n::catalog),
            Lang::SHIPPED[1..]
                .iter()
                .any(|l| myxterm_l10n::catalog(*l).offered)
        );
        assert!(row_shown(myxterm_l10n::catalog));
    }

    /// APP-111 0.1.4: with the built-in catalogs the row offers System, English and the seven drafts, each by its own
    /// name; an OS language that is only a draft does not change what System resolves to.
    #[test]
    fn the_built_in_row_offers_all_eight_languages() {
        let os = vec!["ru-RU".to_string()];
        let c = choices(&os, myxterm_l10n::catalog);
        assert_eq!(c.len(), 9);
        assert_eq!(c[0].label, "System (English)");
        let codes: Vec<&str> = c.iter().map(|c| c.code).collect();
        assert_eq!(
            codes,
            ["", "en", "de", "es", "fr", "pt-BR", "ru", "uk", "zh-CN"]
        );
        for (c, name) in c[2..].iter().zip([
            "Deutsch",
            "Español",
            "Français",
            "Português (Brasil)",
            "Русский",
            "Українська",
            "简体中文",
        ]) {
            assert!(c.label.starts_with(name), "{}", c.label);
        }
        // English output of the English UI: the Language row's own text is unchanged.
        assert_eq!(tr!("Language"), "Language");
    }

    #[test]
    fn choices_name_the_system_language_and_unreviewed_drafts() {
        let os = vec!["ru-RU".to_string()];
        let c = choices(&os, info(&[Lang::Ru, Lang::De], &[Lang::Ru]));
        let labels: Vec<&str> = c.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "System (Русский)",
                "English",
                "Deutsch (not reviewed yet)",
                "Русский"
            ]
        );
        assert_eq!(c[0].code, "");
        assert_eq!(c[3].code, "ru");
        // Unreviewed: the system choice is English (M13).
        let c = choices(&os, info(&[Lang::Ru], &[]));
        assert_eq!(c[0].label, "System (English)");
    }

    /// M13: the offer comes once, only on English with the OS asking for an offered draft.
    #[test]
    fn a_draft_is_offered_until_answered() {
        let os = vec!["de-AT".to_string(), "en".to_string()];
        let offer = |os: &[String], running, drafts, approved, answered| {
            draft_offer(os, running, info(drafts, approved), answered)
        };
        assert_eq!(
            offer(&os, Lang::En, &[Lang::De], &[], false),
            Some(Lang::De)
        );
        assert_eq!(offer(&os, Lang::En, &[Lang::De], &[], true), None);
        assert_eq!(offer(&os, Lang::En, &[], &[], false), None);
        assert_eq!(offer(&os, Lang::En, &[Lang::De], &[Lang::De], false), None);
        assert_eq!(offer(&os, Lang::De, &[Lang::De], &[], false), None);
        assert_eq!(
            offer(&["en-US".into()], Lang::En, &[Lang::De], &[], false),
            None
        );
    }

    /// TAB_LOOK_R1 M8, M12: a stored language that differs from the running one is pending, the running one never is,
    /// and asking changes nothing about the running language.
    #[test]
    fn a_stored_language_waits_for_the_next_start() {
        assert_eq!(pending("ru"), Some(Lang::Ru));
        assert_eq!(pending("en"), None);
        assert_eq!(pending(""), None, "the system's language is English here");
        assert_eq!(myxterm_l10n::current(), Lang::En);
    }

    /// The body of the item that starts with `start` in `src` (to its matching brace).
    fn item_body<'a>(src: &'a str, start: &str) -> &'a str {
        let i = src
            .find(start)
            .unwrap_or_else(|| panic!("{start} is gone: update this test"));
        let open = i + src[i..].find('{').expect("a body");
        let mut depth = 0;
        for (k, c) in src[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &src[i..open + k + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced {start}")
    }

    /// Review M9: what MyXterm writes into the terminal grid itself (the dim X11 line before a system-ssh session) is
    /// English ASCII in every UI language: it is terminal output, copied, logged and searched like the remote text.
    #[test]
    fn text_written_into_the_grid_is_never_translated() {
        for (file, src, start) in [
            (
                "terminal_view.rs",
                include_str!("terminal_view.rs"),
                "fn local_notice(",
            ),
            ("connect.rs", include_str!("connect.rs"), "impl SystemX11 {"),
        ] {
            let body = item_body(src, start);
            assert!(
                !body.contains("tr!(") && !body.contains("trn!(") && !body.contains("l10n"),
                "{file} {start}: text for the grid goes through a translation"
            );
            assert!(
                body.is_ascii(),
                "{file} {start}: text for the grid is ASCII"
            );
        }
    }

    #[test]
    fn lists_and_sentences_read_as_before_in_english() {
        let s = |v: &[&str]| and_list(v.iter().map(|s| (*s).to_string()).collect());
        assert_eq!(s(&[]), "");
        assert_eq!(s(&["a"]), "a");
        assert_eq!(s(&["a", "b"]), "a and b");
        assert_eq!(s(&["a", "b", "c"]), "a, b and c");
        assert_eq!(s(&["a", "b", "c", "d"]), "a, b, c and d");
        assert_eq!(sentences("One.", "Two."), "One. Two.");
    }
}
