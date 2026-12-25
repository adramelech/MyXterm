//! Text of imported files that isn't UTF-8 (issue #431): Windows programs write it in the computer's own code page and
//! don't say which. MyXterm takes this computer's when it fits, tells Cyrillic from Western text by its bytes, and
//! lets the user pick another before anything is saved.

use encoding_rs as enc;
use std::sync::OnceLock;

/// This computer's code page ([`set_system`]).
static SYSTEM: OnceLock<CodePage> = OnceLock::new();

/// Tells the importers this computer's own code page (Windows only; the app asks the system). The first answer stays.
pub fn set_system(page: CodePage) {
    let _ = SYSTEM.set(page);
}

pub fn system() -> Option<CodePage> {
    SYSTEM.get().copied()
}

/// A Windows code page by its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodePage(u16);

/// Every code page offered, Western first.
pub const ALL: [CodePage; 14] = [
    CodePage(1252),
    CodePage(1251),
    CodePage(1250),
    CodePage(1253),
    CodePage(1254),
    CodePage(1255),
    CodePage(1256),
    CodePage(1257),
    CodePage(1258),
    CodePage(874),
    CodePage(932),
    CodePage(936),
    CodePage(949),
    CodePage(950),
];

impl CodePage {
    pub const WESTERN: CodePage = CodePage(1252);
    pub const CYRILLIC: CodePage = CodePage(1251);

    /// `None` for a number that isn't in [`ALL`] (65001 is UTF-8, which needs no guess).
    pub fn new(number: u32) -> Option<CodePage> {
        ALL.into_iter().find(|c| u32::from(c.0) == number)
    }

    pub fn number(self) -> u16 {
        self.0
    }

    fn encoding(self) -> &'static enc::Encoding {
        match self.0 {
            1251 => enc::WINDOWS_1251,
            1250 => enc::WINDOWS_1250,
            1253 => enc::WINDOWS_1253,
            1254 => enc::WINDOWS_1254,
            1255 => enc::WINDOWS_1255,
            1256 => enc::WINDOWS_1256,
            1257 => enc::WINDOWS_1257,
            1258 => enc::WINDOWS_1258,
            874 => enc::WINDOWS_874,
            932 => enc::SHIFT_JIS,
            936 => enc::GBK,
            949 => enc::EUC_KR,
            950 => enc::BIG5,
            _ => enc::WINDOWS_1252,
        }
    }

    /// The next one of [`ALL`], round.
    pub fn next(self) -> CodePage {
        let i = ALL.iter().position(|c| *c == self).unwrap_or(0);
        ALL[(i + 1) % ALL.len()]
    }

    /// Bytes this code page doesn't have become U+FFFD, and the flag is set.
    pub fn decode(self, bytes: &[u8]) -> (String, bool) {
        let (text, bad) = self.encoding().decode_without_bom_handling(bytes);
        (text.into_owned(), bad)
    }
}

/// The text of `bytes`, and the code page it was read with: `None` when it is UTF-8 (a leading byte-order mark is
/// dropped). `chosen`: the user's pick; `system`: this computer's code page, on Windows.
pub fn read(
    bytes: &[u8],
    chosen: Option<CodePage>,
    system: Option<CodePage>,
) -> (String, Option<CodePage>) {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_string(), None);
    }
    let page = chosen.unwrap_or_else(|| guess(bytes, system));
    (page.decode(bytes).0, Some(page))
}

/// The likeliest code page of `bytes`, which aren't UTF-8.
fn guess(bytes: &[u8], system: Option<CodePage>) -> CodePage {
    let words = high_words(bytes);
    match system.map(|c| c.0) {
        // Two bytes a character: text of another code page almost never fits.
        Some(932 | 936 | 949 | 950) if system.is_some_and(|c| !c.decode(bytes).1) => {
            system.unwrap_or(CodePage::WESTERN)
        }
        // An alphabet of its own: whole words are high bytes.
        Some(874 | 1251 | 1253 | 1255 | 1256) if words => system.unwrap_or(CodePage::WESTERN),
        // Latin letters with accents: high bytes stand alone. A file from a computer with a Cyrillic code page is
        // told from it by its words.
        _ if words && looks_cyrillic(bytes) => CodePage::CYRILLIC,
        Some(1250 | 1254 | 1257 | 1258) => system.unwrap_or(CodePage::WESTERN),
        _ => CodePage::WESTERN,
    }
}

/// Whether most of the high bytes stand in runs of three and more, as in the words of a non-Latin alphabet.
fn high_words(bytes: &[u8]) -> bool {
    let (mut all, mut in_words) = (0usize, 0usize);
    for run in bytes.split(|b| b.is_ascii()) {
        all += run.len();
        if run.len() >= 3 {
            in_words += run.len();
        }
    }
    all > 0 && in_words * 2 > all
}

/// Whether the high bytes are mostly letters of Windows-1251 (А–я from 0xC0; Ё, І, Ї, Є, Ґ, Ў below it) rather than the
/// evenly spread ones of a two-byte code page.
fn looks_cyrillic(bytes: &[u8]) -> bool {
    let high = bytes.iter().filter(|b| !b.is_ascii());
    let (mut all, mut letters) = (0usize, 0usize);
    for b in high {
        all += 1;
        letters += usize::from(matches!(
            b,
            0xC0..=0xFF
                | 0xA8
                | 0xB8
                | 0xB2
                | 0xB3
                | 0xAF
                | 0xBF
                | 0xAA
                | 0xBA
                | 0xA5
                | 0xB4
                | 0xA1
                | 0xA2
        ));
    }
    letters * 4 >= all * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(page: u32, text: &str) -> Vec<u8> {
        let (b, _, bad) = CodePage::new(page).expect("page").encoding().encode(text);
        assert!(!bad, "{text}");
        b.into_owned()
    }

    #[test]
    fn utf8_needs_no_code_page() {
        let sys = CodePage::new(1251);
        assert_eq!(
            read("Серверы".as_bytes(), None, sys),
            ("Серверы".into(), None)
        );
        assert_eq!(
            read(b"\xEF\xBB\xBFplain", None, None),
            ("plain".into(), None)
        );
    }

    /// Issue #431: names in Cyrillic from a Russian Windows, imported on any computer.
    #[test]
    fn cyrillic_names_are_read_on_every_computer() {
        for text in [
            "[Bookmarks]\r\nSubRep=Серверы\\Маршрутизаторы\r\nШлюз офиса= #109#0%10.0.0.1%22%админ",
            "Name=Київ, вузол зв’язку",
            "Ёлка=1",
            "Сервер №1",
        ] {
            let b = bytes(1251, text);
            for system in [
                None,
                CodePage::new(1251),
                CodePage::new(1252),
                CodePage::new(1250),
            ] {
                assert_eq!(
                    read(&b, None, system),
                    (text.to_string(), Some(CodePage::CYRILLIC)),
                    "{system:?}"
                );
            }
        }
    }

    #[test]
    fn western_names_stay_western() {
        let b = bytes(
            1252,
            "Café Zürich=1\r\nMálaga=2\r\nServidor de producción=3 €",
        );
        for system in [None, CodePage::new(1252), CodePage::new(1251)] {
            let (text, page) = read(&b, None, system);
            assert!(text.contains("Café Zürich") && text.contains('€'), "{text}");
            assert_eq!(page, Some(CodePage::WESTERN), "{system:?}");
        }
    }

    #[test]
    fn this_computers_code_page_is_used_where_it_fits() {
        for (page, text) in [
            (1250, "Łódź serwer główny"),
            (1253, "Διακομιστής"),
            (1255, "שרת ראשי"),
            (1256, "الخادم الرئيسي"),
            (932, "本番サーバー"),
            (936, "生产服务器"),
            (949, "운영 서버"),
            (950, "正式伺服器"),
        ] {
            let system = CodePage::new(page);
            assert_eq!(
                read(&bytes(page, text), None, system),
                (text.into(), system)
            );
        }
    }

    #[test]
    fn the_users_choice_wins_and_every_page_can_be_reached() {
        let b = bytes(1253, "Διακομιστής");
        let greek = CodePage::new(1253);
        assert_eq!(read(&b, greek, None), ("Διακομιστής".into(), greek));
        let mut page = CodePage::WESTERN;
        let mut seen = Vec::new();
        for _ in 0..ALL.len() {
            seen.push(page);
            page = page.next();
        }
        assert_eq!(page, CodePage::WESTERN);
        assert_eq!(seen, ALL);
        assert_eq!(CodePage::new(65001), None);
        // Every pick decodes every byte to something, never a panic.
        let all: Vec<u8> = (0..=255).collect();
        for p in ALL {
            assert!(!read(&all, Some(p), None).0.is_empty());
        }
    }
}
