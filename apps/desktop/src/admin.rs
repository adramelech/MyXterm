//! The ADMIN class (issue #360; ADR-0015 Amendment 1 and its review, MUSTs M1–M9): a local shell on Windows whose
//! own process token was elevated when it started (`myxterm-elevation`). Pure rules here, so they are tested on
//! every OS with a fake token; the views only ask these functions.
//!
//! - **Source of truth**: the shell's token, read once per shell process. Never a session file, a preset or an
//!   import, and no per-tab switch removes it ([`pane_admin`] takes nothing else).
//! - **Scope** (M8): local panes only; a remote pane in an elevated MyXterm keeps its own class (PROD stays PROD).
//!   Windows only: elsewhere the token is never read, so nothing is ADMIN.
//! - **What it does not promise** (M4): ADMIN means the shell was *started* elevated. `sudo`, `gsudo` or `runas`
//!   inside a pane are not followed, so a pane without ADMIN is not a promise that nothing elevated runs there.
//! - **Paste** (M1, M2): the strict rule of PROD (any line break, a trailing one included, or a hidden character
//!   waits for Enter) on every paste route; mouse and right-click paste follow the user's setting (refused for
//!   PROD only); every mouse paste goes through `paste_text` with one clipboard read.
//! - **Multi-input**: an ADMIN pane receives nothing unless included, like PROD (`multi_input::Guard`).
//! - **Close** (M5): the general local-tab rule; ADMIN adds no confirmation of its own.
//! - **MyXterm itself elevated** (M6, M7): "Administrator:" in the window title, a mark in the status bar and a
//!   one-time note; the drag-and-drop message filter is never widened.

use myxterm_l10n::tr;
use myxterm_terminal::Token;

/// The tag, in words: the class is never told by colour alone.
pub const TAG: &str = "ADMIN";

/// The window-title prefix and status-bar mark of an elevated MyXterm (the Windows console's convention).
pub const APP_MARK: &str = "Administrator"; // l10n: not-ui the Windows title convention and a plate: English in every language

/// What the status-bar mark says on hover.
pub fn app_mark_tip() -> &'static str {
    tr!(
        safety,
        "MyXterm runs as administrator: every local shell it opens is ADMIN, and so is every program it starts."
    )
}

/// The one-time note when MyXterm runs elevated (M6): non-modal, never takes focus, shown once per install.
pub fn elevated_note_text() -> &'static str {
    tr!(
        safety,
        "MyXterm is running as administrator. Everything it starts runs elevated too: local shells (marked ADMIN), ssh, helpers, the external editor and a browser opened from a link. Windows blocks dragging files from Explorer onto an elevated window. To work as administrator in one shell only, start MyXterm normally."
    )
}

/// The one-time note to show at start: when MyXterm runs elevated and the note was never shown on this install.
pub fn elevated_note(app_elevated: bool, shown: bool) -> Option<&'static str> {
    (app_elevated && !shown).then_some(elevated_note_text())
}

/// Whether MyXterm runs elevated, for the note. Never in tests: the Windows runner is an administrator, and the note
/// would take the place of the banner a test looks at.
pub fn note_elevated() -> bool {
    !cfg!(test) && myxterm_elevation::app_elevated()
}

/// Whether a pane is ADMIN: a local shell whose token was read elevated, or could not be read (fail-closed, M3).
pub fn pane_admin(local: bool, token: Token) -> bool {
    local && token.is_admin()
}

/// M1: the strict paste rule (any line break or hidden character confirms) for PROD and ADMIN alike.
pub fn strict_paste(prod: bool, admin: bool) -> bool {
    prod || admin
}

/// M1: mouse and right-click paste are refused for PROD only. An ADMIN pane follows the user's own setting: a
/// paste by the user's explicit click into their own elevated shell is the same act as typing it, and the strict
/// rule above still guards it. `prod_right_allowed`: this click is a right click and the user turned on "Allow
/// right-click paste in PROD tabs" (issue #467, off by default). A middle click is never allowed in PROD: it is also
/// the wheel, pressed by accident while scrolling.
pub fn mouse_paste_refused(prod: bool, admin: bool, prod_right_allowed: bool) -> bool {
    let _ = admin;
    prod && !prod_right_allowed
}

/// "Allow right-click paste in PROD tabs" as it counts: a policy that locks it turns it off, never on (issue #467).
pub fn prod_right_paste_allowed(setting: bool, locked: bool) -> bool {
    setting && !locked
}

/// S1: in an ADMIN or PROD pane, the click that brings the pane forward does not paste.
pub fn activation_click_pastes(prod: bool, admin: bool, was_focused: bool) -> bool {
    was_focused || !(prod || admin)
}

/// The window title: `app`, after "Administrator: " when MyXterm runs elevated (M6).
pub fn window_title(app: &str, elevated: bool) -> String {
    if elevated {
        format!("{APP_MARK}: {app}")
    } else {
        app.to_string()
    }
}

/// What the multi-input strip's include button says: excluded classes with their counts, in words.
pub fn excluded_label(prod: usize, admin: usize, included: bool, armed: bool) -> Option<String> {
    let (what, short) = match (prod, admin) {
        (0, 0) => return None,
        (p, 0) => (format!("{p} PROD"), "PROD".to_string()),
        (0, a) => (format!("{a} {TAG}"), TAG.to_string()),
        (p, a) => (
            tr!(safety, "{p} PROD and {a} ADMIN", p = p, a = a),
            tr!(safety, "PROD and ADMIN").to_string(),
        ),
    };
    Some(if included {
        tr!(
            safety,
            "{short} included ({n}) · exclude",
            short = short,
            n = prod + admin
        )
    } else if armed {
        tr!(safety, "Click again to include {what} pane(s)", what = what)
    } else {
        tr!(safety, "{what} pane(s) excluded · include…", what = what)
    })
}

/// The paste card's opening sentence for the receiving pane's class. Whole sentences per class (never a fragment put
/// into the middle of another sentence), counted with CLDR plural forms: a safety surface (UI translations, review M7).
pub fn paste_card_body(lines: usize, trailing_break: bool, prod: bool, admin: bool) -> String {
    if (prod || admin) && lines <= 1 && trailing_break {
        return if prod {
            myxterm_l10n::tr!(
                safety,
                "You're about to paste into a PROD session, and the text ends with a line break: it runs as soon as it arrives."
            )
        } else {
            myxterm_l10n::tr!(
                safety,
                "You're about to paste into an ADMIN shell (administrator rights), and the text ends with a line break: it runs as soon as it arrives."
            )
        }
        .to_owned();
    }
    if prod {
        myxterm_l10n::trn!(
            safety,
            n = lines,
            one = "You're about to paste {n} line into a PROD session.",
            other = "You're about to paste {n} lines into a PROD session."
        )
    } else if admin {
        myxterm_l10n::trn!(
            safety,
            n = lines,
            one = "You're about to paste {n} line into an ADMIN shell (administrator rights).",
            other = "You're about to paste {n} lines into an ADMIN shell (administrator rights)."
        )
    } else {
        myxterm_l10n::trn!(
            safety,
            n = lines,
            one = "You're about to paste {n} line.",
            other = "You're about to paste {n} lines."
        )
    }
}

/// The paste confirmation card's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteCard {
    pub title: String,
    pub body: String,
    pub hint: String,
}

/// What multi-input has to do with a paste that waits on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteGroup {
    No,
    /// Another pane of the group sent it here.
    From,
    /// From here it goes to the other panes too.
    To,
}

/// The whole paste card: [`paste_card_body`], then where the paste came from (multi-input) and what is hidden in it.
/// Built for the screen: an unreviewed translation comes with its English original (review M7).
/// `from`: the group's part in it, and the host of the web page that copied the text.
pub fn paste_card(
    lines: usize,
    trailing_break: bool,
    prod: bool,
    admin: bool,
    (group, page): (PasteGroup, Option<&str>),
    hidden: usize,
    editable: bool,
) -> myxterm_l10n::Modal<PasteCard> {
    myxterm_l10n::modal(|| {
        let mut body = paste_card_body(lines, trailing_break, prod, admin);
        if group == PasteGroup::From {
            body = crate::lang::sentences(
                &body,
                myxterm_l10n::tr!(safety, "Multi-input sent it from another pane."),
            );
        }
        if group == PasteGroup::To {
            body = crate::lang::sentences(
                &body,
                myxterm_l10n::tr!(safety, "Multi-input sends it to the other panes too."),
            );
        }
        if let Some(host) = page {
            body = crate::lang::sentences(
                &body,
                &myxterm_l10n::tr!(
                    safety,
                    "The web page of {host} put this text on the clipboard.",
                    host = host
                ),
            );
        }
        if hidden > 0 {
            body = crate::lang::sentences(
                &body,
                &myxterm_l10n::trn!(
                    safety,
                    n = hidden,
                    one = "It contains {n} hidden or control character (zero-width, bidi or control codes).",
                    other = "It contains {n} hidden or control characters (zero-width, bidi or control codes)."
                ),
            );
        }
        PasteCard {
            title: myxterm_l10n::tr!(safety, "Confirm paste").to_owned(),
            body,
            // The keys are the bound keys' names, never part of a translation (review M7 rule 6).
            hint: if editable {
                // Issue #302: E edits the lines before anything is sent.
                myxterm_l10n::tr!(
                    safety,
                    "{enter}: paste   \u{b7}   {edit}: edit first   \u{b7}   {esc}: cancel",
                    enter = "Enter",
                    edit = "E",
                    esc = "Esc"
                )
            } else {
                myxterm_l10n::tr!(
                    safety,
                    "{enter}: paste   \u{b7}   {esc}: cancel",
                    enter = "Enter",
                    esc = "Esc"
                )
            },
        }
    })
}

/// The paste card's hint while its lines are being edited (issue #302).
pub fn paste_edit_hint() -> String {
    myxterm_l10n::tr!(
        safety,
        "{paste}: paste the text as shown   \u{b7}   {next}: next line   \u{b7}   {esc}: back",
        paste = crate::platform::key("⌘Enter", "Ctrl+Enter"),
        next = "Enter",
        esc = "Esc"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paste_guard::check;
    use proptest::prelude::*;

    /// T1: only a local pane with an elevated or unreadable token is ADMIN; a remote pane never is.
    #[test]
    fn admin_comes_from_the_token_of_a_local_shell_only() {
        for (local, token, admin) in [
            (true, Token::Elevated, true),
            (true, Token::Unreadable, true),
            (true, Token::NotElevated, false),
            (true, Token::NotRead, false),
            (false, Token::Elevated, false),
            (false, Token::Unreadable, false),
        ] {
            assert_eq!(pane_admin(local, token), admin, "{local} {token:?}");
        }
    }

    /// T9: in a MyXterm that itself runs elevated, a remote pane keeps its own class (never ADMIN, whatever the
    /// token reads), and a PROD pane still refuses mouse paste and keeps the strict rule.
    #[test]
    fn t9_a_remote_pane_in_an_elevated_app_keeps_its_class() {
        for token in [
            Token::Elevated,
            Token::Unreadable,
            Token::NotElevated,
            Token::NotRead,
        ] {
            assert!(!pane_admin(false, token), "{token:?}");
        }
        assert!(mouse_paste_refused(true, false, false));
        assert!(strict_paste(true, false));
        assert!(!mouse_paste_refused(false, false, false));
    }

    #[test]
    fn a_policy_lock_turns_right_click_paste_in_prod_off() {
        assert!(prod_right_paste_allowed(true, false));
        for (setting, locked) in [(true, true), (false, true), (false, false)] {
            assert!(
                !prod_right_paste_allowed(setting, locked),
                "{setting} {locked}"
            );
        }
    }

    /// T1, the property half: no session field can produce or remove ADMIN. `pane_admin` reads no session at all,
    /// so this pins the signature: a session's environment, name or any other field reaching it fails to compile.
    #[test]
    fn no_session_field_reaches_the_class() {
        let src = include_str!("admin.rs");
        let sig = src
            .split("pub fn pane_admin(")
            .nth(1)
            .and_then(|s| s.split(')').next())
            .expect("pane_admin");
        assert_eq!(sig, "local: bool, token: Token");
    }

    /// T2: in ADMIN every break character alone at the end of one line confirms, as on PROD.
    #[test]
    fn admin_confirms_a_single_line_ending_in_any_break() {
        let strict = strict_paste(false, true);
        for b in [
            "\n", "\r", "\r\n", "\u{0B}", "\u{0C}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            assert!(
                check(&format!("del /s /q C:\\x{b}")).needs_confirm(strict),
                "{b:?}"
            );
        }
        assert!(
            !check("dir C:\\").needs_confirm(strict),
            "no break, nothing hidden"
        );
        assert!(check("dir\u{202E}x").needs_confirm(strict), "bidi");
        assert!(check("dir\u{200B}").needs_confirm(strict), "zero-width");
        // A plain local pane keeps the general rule.
        assert!(!check("ls -l\n").needs_confirm(strict_paste(false, false)));
    }

    /// T3: mouse paste is refused for PROD only; ADMIN follows the setting (the matrix with every `MousePaste`
    /// value is in terminal_view's `click_paste` tests, fed by this predicate).
    #[test]
    fn mouse_paste_is_refused_for_prod_only() {
        // Issue #467: the user's own switch lets a right click paste in PROD, and changes nothing elsewhere.
        for admin in [false, true] {
            assert!(!mouse_paste_refused(true, admin, true));
            assert!(!mouse_paste_refused(false, admin, true));
        }
        assert!(!mouse_paste_refused(false, true, false));
        assert!(mouse_paste_refused(true, false, false));
        assert!(mouse_paste_refused(true, true, false));
        assert!(!mouse_paste_refused(false, false, false));
    }

    /// T6: ADMIN panes are excluded from multi-input like PROD.
    #[test]
    fn admin_panes_are_guarded_from_multi_input() {
        use crate::multi_input::Guard;
        assert!(Guard::of(false, true).guarded());
        assert!(Guard::of(true, false).guarded());
        assert!(!Guard::of(false, false).guarded());
        assert_eq!(Guard::of(true, true), Guard::Prod, "PROD is named first");
    }

    #[test]
    fn the_activation_click_never_pastes_into_admin() {
        for (prod, admin) in [(false, true), (true, false), (true, true)] {
            assert!(!activation_click_pastes(prod, admin, false));
            assert!(activation_click_pastes(prod, admin, true));
        }
        assert!(activation_click_pastes(false, false, false));
    }

    /// T11: the title prefix when MyXterm runs elevated.
    #[test]
    fn an_elevated_app_says_administrator_in_its_title() {
        assert_eq!(window_title("MyXterm", true), "Administrator: MyXterm");
        assert_eq!(window_title("MyXterm", false), "MyXterm");
        for point in ["runs elevated too", "Explorer", "one shell only"] {
            assert!(elevated_note_text().contains(point), "{point}");
        }
    }

    /// T11: the note comes once, and only for an elevated MyXterm.
    #[test]
    fn the_elevated_note_is_shown_once() {
        assert_eq!(elevated_note(true, false), Some(elevated_note_text()));
        assert_eq!(
            elevated_note(true, true),
            None,
            "already shown on this install"
        );
        assert_eq!(elevated_note(false, false), None);
        let mut s = crate::app_settings::Settings::default();
        assert!(!s.elevated_note_shown);
        assert!(
            !toml::to_string(&s)
                .expect("write")
                .contains("elevated_note")
        );
        s.elevated_note_shown = true;
        let back: crate::app_settings::Settings =
            toml::from_str(&toml::to_string(&s).expect("write")).expect("read");
        assert!(back.elevated_note_shown, "remembered");
    }

    /// T8: the multi-input strip names ADMIN in words.
    #[test]
    fn the_multi_input_strip_names_the_excluded_classes() {
        assert_eq!(excluded_label(0, 0, false, false), None);
        assert_eq!(
            excluded_label(0, 2, false, false).as_deref(),
            Some("2 ADMIN pane(s) excluded · include…")
        );
        assert_eq!(
            excluded_label(1, 2, false, true).as_deref(),
            Some("Click again to include 1 PROD and 2 ADMIN pane(s)")
        );
        assert_eq!(
            excluded_label(1, 2, true, false).as_deref(),
            Some("PROD and ADMIN included (3) · exclude")
        );
        assert_eq!(
            excluded_label(2, 0, false, false).as_deref(),
            Some("2 PROD pane(s) excluded · include…"),
            "PROD alone reads as before"
        );
        assert_eq!(
            excluded_label(2, 0, true, false).as_deref(),
            Some("PROD included (2) · exclude")
        );
    }

    /// T8: the paste card says ADMIN.
    #[test]
    fn the_paste_card_names_an_admin_shell() {
        let b = paste_card_body(1, true, false, true);
        assert!(b.contains("ADMIN shell") && b.contains("line break"), "{b}");
        let b = paste_card_body(3, true, false, true);
        assert!(b.contains("3 lines into an ADMIN shell"), "{b}");
        let b = paste_card_body(1, true, true, true);
        assert!(b.contains("PROD session"), "PROD is named first: {b}");
        assert_eq!(
            paste_card_body(2, false, false, false),
            "You're about to paste 2 lines."
        );
    }

    /// APP-111 (review M12): the whole card reads exactly as before in English, and has no original there.
    #[test]
    fn the_paste_card_reads_as_before_in_english() {
        let c = paste_card(3, true, true, false, (PasteGroup::From, None), 2, false);
        assert_eq!(c.original, None);
        assert_eq!(c.text.title, "Confirm paste");
        assert_eq!(
            c.text.body,
            "You're about to paste 3 lines into a PROD session. Multi-input sent it from another pane. It contains 2 \
             hidden or control characters (zero-width, bidi or control codes)."
        );
        assert_eq!(c.text.hint, "Enter: paste   \u{b7}   Esc: cancel");
        let c = paste_card(
            1,
            false,
            false,
            false,
            (PasteGroup::No, Some("192.0.2.1")),
            0,
            true,
        );
        assert_eq!(
            c.text.body,
            "You're about to paste 1 line. The web page of 192.0.2.1 put this text on the clipboard."
        );
        let c = paste_card(1, true, false, true, (PasteGroup::No, None), 1, false);
        assert_eq!(
            c.text.body,
            "You're about to paste into an ADMIN shell (administrator rights), and the text ends with a line break: \
             it runs as soon as it arrives. It contains 1 hidden or control character (zero-width, bidi or control \
             codes)."
        );
        assert_eq!(
            paste_card_body(1, false, false, false),
            "You're about to paste 1 line."
        );
        assert_eq!(
            paste_card_body(1, true, true, false),
            "You're about to paste into a PROD session, and the text ends with a line break: it runs as soon as it \
             arrives."
        );
        assert_eq!(
            paste_card_body(0, true, false, false),
            "You're about to paste 0 lines."
        );
    }

    /// APP-111 (review M7): in Russian, the unreviewed draft of the card comes with the English original; the
    /// plates PROD and ADMIN stay as they are in the draft.
    #[test]
    fn the_paste_card_draft_comes_with_its_original() {
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Ru, || {
            let c = paste_card(2, false, true, false, (PasteGroup::No, None), 0, false);
            assert!(c.text.body.contains("PROD"), "{}", c.text.body);
            assert_ne!(
                c.text.body,
                "You're about to paste 2 lines into a PROD session."
            );
            let o = c.original.expect("an unreviewed draft has its original");
            assert_eq!(o.body, "You're about to paste 2 lines into a PROD session.");
            assert_eq!(o.title, "Confirm paste");
            // Outside a modal surface, safety text in a draft language is English.
            assert_eq!(
                paste_card_body(2, false, true, false),
                "You're about to paste 2 lines into a PROD session."
            );
        });
        // The pseudo-locale: every word wrapped, the plates and the count untouched.
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Pseudo, || {
            let c = paste_card(5, false, false, true, (PasteGroup::No, None), 0, false);
            assert!(
                c.text.body.starts_with('\u{27e6}')
                    && c.text.body.contains("ADMIN")
                    && c.text.body.contains('5')
            );
        });
    }

    /// T12 / M7: an elevated MyXterm never widens the window's message filter to let drag and drop from a lower
    /// integrity level through (it would open the window to every lower-integrity process). No source calls it.
    #[test]
    fn the_message_filter_is_never_widened() {
        let needle = ["ChangeWindow", "MessageFilter"].concat();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut stack = vec![
            root.join("apps"),
            root.join("crates"),
            root.join("third_party"),
        ];
        let mut seen = 0;
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if p.file_name().is_some_and(|n| n != "target" && n != ".git") {
                        stack.push(p);
                    }
                } else if p.extension().is_some_and(|x| x == "rs") {
                    seen += 1;
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    assert!(!text.contains(&needle), "{}", p.display());
                }
            }
        }
        assert!(seen > 100, "scanned {seen} files");
    }

    proptest! {
        /// T2 with the PROD property: any break anywhere confirms in ADMIN.
        #[test]
        fn any_break_anywhere_asks_in_admin(
            a in "[a-z ]{0,20}",
            b in prop::sample::select(vec!["\n", "\r", "\r\n", "\u{0B}", "\u{0C}", "\u{85}", "\u{2028}", "\u{2029}"]),
            c in "[a-z ]{0,20}",
        ) {
            let text = format!("{a}{b}{c}");
            prop_assert!(check(&text).needs_confirm(strict_paste(false, true)), "{:?}", text);
        }
    }
}
