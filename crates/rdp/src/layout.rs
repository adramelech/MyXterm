//! Keyboard layouts by their Windows id (issue #544): what the remote computer is told, from what this computer calls
//! its own layout.
//!
//! Two ways to type (`desktop.keyboard` of a session): as always, this computer makes the characters and the remote is
//! told [`US`], because [`crate::input`] types them on a US keyboard; or the remote computer makes them, then it gets the
//! keys themselves ([`crate::input::Keyboard::physical`]) and is told a layout to start with. A Windows server loads that
//! layout at sign-in; which one is in use later is the remote's own business.

/// English (United States).
pub const US: u32 = 0x409;

/// One layout: the Windows id, its name in its own language (empty: not offered in the list), its English name (the
/// list's search finds it), macOS names (`com.apple.keylayout.…`) and xkb descriptions (Linux).
struct Layout(u32, &'static str, &'static str, &'static str, &'static str);

/// `|` separates names.
#[rustfmt::skip]
const LAYOUTS: &[Layout] = &[
    Layout(0x0409, "English (US)", "English United States", "US|ABC|USExtended|Australian", "English (US)|English"),
    Layout(0x20409, "English (US, International)", "English United States", "USInternational-PC", "English (US, intl., with dead keys)|English (intl., with AltGr dead keys)"),
    Layout(0x10409, "English (Dvorak)", "English Dvorak", "Dvorak|DVORAK-QWERTYCMD", "English (Dvorak)"),
    Layout(0x60409, "", "", "Colemak", "English (Colemak)"),
    Layout(0x0809, "English (UK)", "English United Kingdom British", "British|British-PC", "English (UK)"),
    Layout(0x1809, "", "", "Irish|IrishExtended", "Irish"),
    Layout(0x0419, "Русский", "Russian", "Russian|RussianWin|Russian-Phonetic", "Russian"),
    Layout(0x10419, "Русский (машинопись)", "Russian Typewriter", "", "Russian (typewriter)"),
    Layout(0x0422, "Українська", "Ukrainian", "Ukrainian|Ukrainian-QWERTY", "Ukrainian"),
    Layout(0x20422, "Українська (розширена)", "Ukrainian Enhanced", "Ukrainian-PC", ""),
    Layout(0x0423, "Беларуская", "Belarusian", "Byelorussian", "Belarusian"),
    Layout(0x0407, "Deutsch", "German Germany Austria", "German|German-DIN-2137|Austrian", "German"),
    Layout(0x0807, "Deutsch (Schweiz)", "German Switzerland Swiss", "SwissGerman", "German (Switzerland)"),
    Layout(0x040C, "Français", "French France", "French|French-PC|French-numerical", "French"),
    Layout(0x080C, "Français (Belgique)", "French Belgium Belgian", "Belgian", "Belgian"),
    Layout(0x100C, "Français (Suisse)", "French Switzerland Swiss", "SwissFrench", "French (Switzerland)"),
    Layout(0x1009, "Français (Canada)", "French Canada Canadian", "Canadian|Canadian-CSA", "French (Canada)"),
    Layout(0x0413, "Nederlands", "Dutch", "Dutch", "Dutch"),
    Layout(0x040A, "Español", "Spanish Spain", "Spanish|Spanish-ISO", "Spanish"),
    Layout(0x080A, "Español (Latinoamérica)", "Spanish Latin America", "LatinAmerican", "Spanish (Latin American)"),
    Layout(0x0816, "Português (Portugal)", "Portuguese Portugal", "Portuguese", "Portuguese"),
    Layout(0x0416, "Português (Brasil)", "Portuguese Brazil Brazilian ABNT", "Brazilian|Brazilian-Pro", "Portuguese (Brazil)"),
    Layout(0x10416, "Português (Brasil, ABNT2)", "Portuguese Brazil Brazilian ABNT2", "Brazilian-ABNT2", ""),
    Layout(0x0410, "Italiano", "Italian", "Italian|Italian-Pro", "Italian"),
    Layout(0x0415, "Polski (programisty)", "Polish Programmers", "PolishPro", "Polish"),
    Layout(0x10415, "", "", "Polish", "Polish (QWERTZ)"),
    Layout(0x0405, "Čeština", "Czech", "Czech", "Czech"),
    Layout(0x10405, "Čeština (QWERTY)", "Czech QWERTY", "Czech-QWERTY", "Czech (QWERTY)"),
    Layout(0x041B, "Slovenčina", "Slovak", "Slovak", "Slovak"),
    Layout(0x1041B, "Slovenčina (QWERTY)", "Slovak QWERTY", "Slovak-QWERTY", "Slovak (QWERTY)"),
    Layout(0x040E, "Magyar", "Hungarian", "Hungarian|Hungarian-QWERTY", "Hungarian"),
    Layout(0x10418, "Română", "Romanian", "Romanian|Romanian-Standard", "Romanian"),
    Layout(0x041A, "Hrvatski", "Croatian Bosnian", "Croatian|Croatian-PC", "Croatian|Bosnian"),
    Layout(0x0424, "Slovenščina", "Slovenian", "Slovenian", "Slovenian"),
    Layout(0x0C1A, "Српски", "Serbian Cyrillic", "Serbian", "Serbian"),
    Layout(0x081A, "Srpski", "Serbian Latin", "Serbian-Latin", "Serbian (Latin)|Montenegrin"),
    Layout(0x30402, "Български", "Bulgarian", "Bulgarian", "Bulgarian"),
    Layout(0x40402, "Български (фонетична)", "Bulgarian Phonetic", "Bulgarian-Phonetic", "Bulgarian (traditional phonetic)|Bulgarian (new phonetic)"),
    Layout(0x042F, "Македонски", "Macedonian", "Macedonian", "Macedonian"),
    Layout(0x0408, "Ελληνικά", "Greek", "Greek|GreekPolytonic", "Greek"),
    Layout(0x041F, "Türkçe (Q)", "Turkish Q", "Turkish-QWERTY|Turkish-QWERTY-PC|Turkish-Standard", "Turkish"),
    Layout(0x1041F, "Türkçe (F)", "Turkish F", "Turkish", "Turkish (F)"),
    Layout(0x0406, "Dansk", "Danish", "Danish", "Danish"),
    Layout(0x041D, "Svenska", "Swedish", "Swedish|Swedish-Pro", "Swedish"),
    Layout(0x0414, "Norsk", "Norwegian", "Norwegian|NorwegianExtended", "Norwegian"),
    Layout(0x040B, "Suomi", "Finnish", "Finnish|FinnishExtended", "Finnish"),
    Layout(0x040F, "Íslenska", "Icelandic", "Icelandic", "Icelandic"),
    Layout(0x0425, "Eesti", "Estonian", "Estonian", "Estonian"),
    Layout(0x10426, "Latviešu", "Latvian", "Latvian", "Latvian"),
    Layout(0x10427, "Lietuvių", "Lithuanian", "Lithuanian", "Lithuanian"),
    Layout(0x043F, "Қазақ", "Kazakh", "Kazakh", "Kazakh"),
    Layout(0x10437, "ქართული", "Georgian", "Georgian-QWERTY", "Georgian"),
    Layout(0x042B, "Հայերեն", "Armenian", "Armenian-HMQWERTY|Armenian-WesternQWERTY", "Armenian"),
    Layout(0x040D, "עברית", "Hebrew", "Hebrew|Hebrew-PC|Hebrew-QWERTY", "Hebrew"),
    Layout(0x0401, "العربية", "Arabic", "Arabic|ArabicPC|Arabic-QWERTY", "Arabic"),
    Layout(0x0429, "فارسی", "Persian Farsi", "Persian|Persian-ISIRI2901|Persian-QWERTY", "Persian"),
    Layout(0x0439, "हिन्दी", "Hindi Devanagari", "Devanagari|Devanagari-QWERTY", "Indian|Hindi (Bolnagri)"),
    Layout(0x041E, "ไทย", "Thai", "Thai|Thai-PattaChote", "Thai"),
    Layout(0x042A, "Tiếng Việt", "Vietnamese", "Vietnamese", "Vietnamese"),
    Layout(0x0411, "日本語", "Japanese", "", "Japanese"),
    Layout(0x0412, "한국어", "Korean", "", "Korean"),
    Layout(0x0804, "中文（简体）", "Chinese Simplified", "", "Chinese"),
    Layout(0x0404, "中文（繁體）", "Chinese Traditional", "", "Taiwanese"),
];

/// One row of the list to choose from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub id: u32,
    /// In its own language, as in every list of languages: the one who types it finds it.
    pub name: &'static str,
    pub english: &'static str,
}

/// The layouts a session can ask for by name.
pub fn choices() -> impl Iterator<Item = Choice> {
    LAYOUTS.iter().filter(|l| !l.1.is_empty()).map(|l| Choice {
        id: l.0,
        name: l.1,
        english: l.2,
    })
}

/// A layout's name, or its id for one that isn't in the list (a file written by hand).
pub fn name(id: u32) -> String {
    (choices().find(|c| c.id == id)).map_or_else(|| format!("{id:08X}"), |c| c.name.to_string())
}

/// The Windows id for what this computer calls its layout: a Windows id in hex, `com.apple.keylayout.Russian`, or an xkb
/// description ("Russian (phonetic)"). `None` for one that Windows has no layout for.
pub fn from_os(id: &str) -> Option<u32> {
    let id = id.trim();
    if id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return u32::from_str_radix(id, 16).ok().filter(|i| *i != 0);
    }
    let listed = |names: &str, want: &str| !want.is_empty() && names.split('|').any(|n| n == want);
    if let Some(mac) = id.strip_prefix("com.apple.keylayout.") {
        let of = |want: &str| LAYOUTS.iter().find(|l| listed(l.3, want)).map(|l| l.0);
        return of(mac).or_else(|| of(mac.split('-').next()?));
    }
    if let Some(mac) = id.strip_prefix("com.apple.inputmethod.") {
        return Some(match mac.split('.').next()? {
            "Kotoeri" => 0x0411,
            "Korean" => 0x0412,
            "SCIM" => 0x0804,
            "TCIM" => 0x0404,
            _ => return None,
        });
    }
    let of = |want: &str| LAYOUTS.iter().find(|l| listed(l.4, want)).map(|l| l.0);
    of(id).or_else(|| of(id.split(" (").next()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computers_layout_has_a_windows_id() {
        for (os, want) in [
            ("00000419", 0x419),
            ("00020422", 0x20422),
            ("com.apple.keylayout.US", US),
            ("com.apple.keylayout.ABC", US),
            ("com.apple.keylayout.Russian", 0x419),
            ("com.apple.keylayout.RussianWin", 0x419),
            ("com.apple.keylayout.ABC-AZERTY", US),
            ("com.apple.keylayout.German-DIN-2137", 0x407),
            ("com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese", 0x411),
            ("English (US)", US),
            ("English (US, euro on 5)", US),
            ("Russian", 0x419),
            ("Russian (phonetic)", 0x419),
            ("German (no dead keys)", 0x407),
            ("German (Switzerland)", 0x807),
        ] {
            assert_eq!(from_os(os), Some(want), "{os}");
        }
        for os in ["", "unknown", "00000000", "com.apple.keylayout.", "Klingon"] {
            assert_eq!(from_os(os), None, "{os:?}");
        }
    }

    #[test]
    fn the_list_has_every_layout_once() {
        let mut ids: Vec<u32> = LAYOUTS.iter().map(|l| l.0).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
        let mut names: Vec<_> = choices().map(|c| c.name).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n);
        for part in [|l: &Layout| l.3, |l: &Layout| l.4] {
            let mut all: Vec<_> = (LAYOUTS.iter())
                .flat_map(|l| part(l).split('|'))
                .filter(|n| !n.is_empty())
                .collect();
            let n = all.len();
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), n, "one name, one layout");
        }
        assert_eq!(name(0x419), "Русский");
        assert_eq!(name(0xA_0409), "000A0409");
    }
}
