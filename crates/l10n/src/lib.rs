//! MyXterm's UI translation layer (APP-111, issue #305; design `docs/design/UI_I18N.md`, review
//! `FABLE_UI_I18N_2026-12-17` M1–M13).
//!
//! English stays in the code, inside [`tr!`] and [`trn!`]. Each message is keyed by a hash of its English text
//! ([`key`]); the catalogs (`l10n/app/<lang>.toml`) are turned into static tables by this crate's build script.
//!
//! - **Static text** ([`tr!`] with no values) is a `&'static str`. After the first use of a call site, a lookup is
//!   one atomic load and a branch in English, and two loads and an index otherwise: no allocation, no hashing, no
//!   search (review M5). Hand it to GPUI as a `&'static str` or through `SharedString::new_static`, never through
//!   `SharedString::from` (which copies text longer than 23 bytes).
//! - **Text with values** builds one `String`, as `format!` does. The English path *is* `format!`, so English output
//!   is byte for byte what the code produced before it was wrapped.
//! - **English until installed** (M11): nothing is translated until [`install`] runs, and only the GUI path of the
//!   app's `main()` calls it. Tests, CLI paths and helper processes are English on any OS language.
//! - **Who may use it** (M1): only `apps/desktop`. `deny.toml` and `cargo xtask l10n check` both refuse any other
//!   crate depending on this one, so no protocol, log, file or wire text can be translated.
//! - **Safety text** (M7): [`tr!`]`(safety, …)` shows a translation only when a native reader reviewed it. Inside
//!   [`modal`] (confirmation sheets and cards) an unreviewed draft is shown with the English original under it.
//!   [`tr!`]`(button, …)` is a button on a safety surface: reviewed or English, never a draft.
//!
//! What the compiler refuses (each block below must fail to compile):
//!
//! ```
//! use myxterm_l10n::{tr, trn};
//! let host = "db";
//! assert_eq!(tr!("Close \u{201c}{host}\u{201d}?", host = host), "Close \u{201c}db\u{201d}?");
//! assert_eq!(trn!(n = 2usize, one = "{n} tab", other = "{n} tabs"), "2 tabs");
//! ```
//! ```compile_fail
//! myxterm_l10n::tr!("Close {host}?"); // a placeholder in a message given no values
//! ```
//! ```compile_fail
//! myxterm_l10n::tr!("Close {host} {port}?", host = "h"); // a placeholder without its value
//! ```
//! ```compile_fail
//! myxterm_l10n::tr!("Close {host}?", host = "h", port = 22); // a value the message does not use
//! ```
//! ```compile_fail
//! myxterm_l10n::tr!("Close {}?", host = "h"); // positional
//! ```
//! ```compile_fail
//! myxterm_l10n::tr!("Close {host:>8}?", host = "h"); // a format spec
//! ```
//! ```compile_fail
//! let text = "Close"; myxterm_l10n::tr!(text); // not a literal
//! ```
//! ```compile_fail
//! myxterm_l10n::trn!(n = 2usize, one = "{n} tab"); // no `other`
//! ```
//! ```compile_fail
//! myxterm_l10n::trn!(n = 2usize, one = "one tab", other = "{n} tabs"); // a form without {n}
//! ```

#![forbid(unsafe_code)]

mod choose;
mod plural;
mod pseudo;
mod shared;

use std::cell::Cell;
use std::fmt::{self, Display};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

pub use choose::{CatalogInfo, catalog, choose, parse_tag};
pub use plural::{Cat, category};
pub use shared::key;

/// The UI languages. English is the source and the default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Lang {
    En = 0,
    De = 1,
    Es = 2,
    Fr = 3,
    PtBr = 4,
    Ru = 5,
    Uk = 6,
    ZhCn = 7,
    /// The pseudo-locale (`en-XA`): accented, about 40 % longer, bracketed. For tests only: never offered, never
    /// chosen from the environment, a setting or the OS.
    Pseudo = 8,
}

impl Lang {
    /// The shipped languages, in table order.
    pub const SHIPPED: [Lang; 8] = [
        Lang::En,
        Lang::De,
        Lang::Es,
        Lang::Fr,
        Lang::PtBr,
        Lang::Ru,
        Lang::Uk,
        Lang::ZhCn,
    ];

    /// The BCP 47 tag, as the setting and the catalogs write it.
    pub const fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::De => "de",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::PtBr => "pt-BR",
            Lang::Ru => "ru",
            Lang::Uk => "uk",
            Lang::ZhCn => "zh-CN",
            Lang::Pseudo => "en-XA",
        }
    }

    /// The language's own name (never translated: a reader finds their language in any UI language).
    pub const fn autonym(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::De => "Deutsch",
            Lang::Es => "Español",
            Lang::Fr => "Français",
            Lang::PtBr => "Português (Brasil)",
            Lang::Ru => "Русский",
            Lang::Uk => "Українська",
            Lang::ZhCn => "简体中文",
            Lang::Pseudo => "Pseudo (en-XA)",
        }
    }

    /// The shipped language with exactly this code (any case), as stored by the Settings row.
    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::SHIPPED
            .into_iter()
            .find(|l| l.code().eq_ignore_ascii_case(code.trim()))
    }

    const fn from_u8(v: u8) -> Lang {
        match v {
            1 => Lang::De,
            2 => Lang::Es,
            3 => Lang::Fr,
            4 => Lang::PtBr,
            5 => Lang::Ru,
            6 => Lang::Uk,
            7 => Lang::ZhCn,
            8 => Lang::Pseudo,
            _ => Lang::En,
        }
    }
}

// ---------- Tables (generated from the catalogs by build.rs) ----------

/// One table per shipped language, in [`Lang::SHIPPED`] order (English's is empty).
pub struct TableSet {
    pub tables: [Table; 8],
}

/// A language's catalog, as built: keys sorted, entries in the same order.
pub struct Table {
    /// The language is offered in the Settings picker (`[language] offered`).
    pub offered: bool,
    /// A native reader who read the whole catalog (`[language] approved_by`), or empty. Only such a language follows
    /// the OS language (M13), and only then does the picker drop "not reviewed yet".
    pub approved_by: &'static str,
    pub keys: &'static [u64],
    pub entries: &'static [Entry],
}

/// One translated message.
pub struct Entry {
    /// Reviewed by a native reader (`reviewed = "…"` in the catalog).
    pub reviewed: bool,
    pub forms: Forms,
}

/// A message's text: one form, or one per plural category (indexed by [`Cat`]; empty = not used by the language).
pub enum Forms {
    Text(&'static str),
    Plural([&'static str; 4]),
}

impl Forms {
    fn text(&self) -> &'static str {
        match self {
            Forms::Text(t) => t,
            Forms::Plural(p) => p[Cat::Other as usize],
        }
    }
}

mod generated {
    // `Entry` and `Forms` are unused while every catalog is empty.
    #[allow(unused_imports)]
    use super::{Entry, Forms, Table, TableSet};
    include!(concat!(env!("OUT_DIR"), "/tables.rs"));
}

// ---------- The language of this process ----------

/// The installed language. English (0) until [`install`].
static BASE: AtomicU8 = AtomicU8::new(0);
/// What a lookup reads first: [`BASE`], or [`THREAD`] while a test overrides the language on its own thread.
static CURRENT: AtomicU8 = AtomicU8::new(0);
const THREAD: u8 = 0xff;
/// The tables lookups use: the generated ones, or a test's own.
static SET: OnceLock<&'static TableSet> = OnceLock::new();
/// How many [`with_lang`] scopes are open, process-wide.
static OVERRIDES: Mutex<usize> = Mutex::new(0);

#[derive(Clone, Copy)]
struct Local {
    /// This thread's language while a [`with_lang`] scope is open on it ([`THREAD`] = none).
    lang: u8,
    /// Inside [`english`]: every lookup returns the English.
    force_en: bool,
    /// Inside [`modal`]: a safety draft may be shown (with the original under it).
    modal: u16,
    /// A safety draft was shown since the innermost [`modal`] began.
    draft_used: bool,
}

thread_local! {
    static LOCAL: Cell<Local> = const {
        Cell::new(Local { lang: THREAD, force_en: false, modal: 0, draft_used: false })
    };
}

/// Sets the UI language for the rest of the process, with the catalogs built into this binary. Call once, from the
/// app's GUI start-up path only, before the first frame (M11).
pub fn install(lang: Lang) {
    install_with(lang, &generated::TABLES);
}

/// [`install`] with other tables (tests). The first table set a process uses stays: one set per process.
pub fn install_with(lang: Lang, set: &'static TableSet) {
    let _ = SET.set(set);
    BASE.store(lang as u8, Relaxed);
    let open = *OVERRIDES.lock().unwrap_or_else(PoisonError::into_inner);
    if open == 0 {
        CURRENT.store(lang as u8, Relaxed);
    }
}

/// The language lookups on this thread use now.
pub fn current() -> Lang {
    Lang::from_u8(lang_now())
}

fn lang_now() -> u8 {
    let c = CURRENT.load(Relaxed);
    if c != THREAD {
        return c;
    }
    let l = LOCAL.with(Cell::get).lang;
    if l == THREAD { BASE.load(Relaxed) } else { l }
}

/// Runs `f` with this thread's lookups in `lang`: tests, and the few lines that speak a language the app is not running
/// in (the offer to switch to it, "saved" beside a language just chosen). Other threads keep the installed language, so tests that run
/// in parallel under plain `cargo test` never see each other's language (M11). Uses the generated tables unless a
/// test installed its own first.
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    struct Restore(u8);
    impl Drop for Restore {
        fn drop(&mut self) {
            LOCAL.with(|l| {
                let mut v = l.get();
                v.lang = self.0;
                l.set(v);
            });
            let mut open = OVERRIDES.lock().unwrap_or_else(PoisonError::into_inner);
            *open -= 1;
            if *open == 0 {
                CURRENT.store(BASE.load(Relaxed), Relaxed);
            }
        }
    }
    let _ = SET.get_or_init(|| &generated::TABLES);
    {
        let mut open = OVERRIDES.lock().unwrap_or_else(PoisonError::into_inner);
        *open += 1;
        CURRENT.store(THREAD, Relaxed);
    }
    let prev = LOCAL.with(|l| {
        let mut v = l.get();
        let prev = v.lang;
        v.lang = lang as u8;
        l.set(v);
        prev
    });
    let _restore = Restore(prev);
    f()
}

// ---------- Call sites ----------

/// What kind of surface a message is on (review M7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Ordinary text: any current translation, a machine draft included (the language is opt-in and says "not
    /// reviewed yet").
    Plain,
    /// Text on a safety surface: a translation only when a native reader reviewed it; otherwise English, or, inside
    /// [`modal`], the draft with the English original under it.
    Safety,
    /// A button on a safety surface: reviewed or English, never a draft (a swapped "Paste" / "Cancel" is the worst
    /// error a translation can make).
    Button,
}

/// One `tr!` / `trn!` call site: a `static` the macro creates. It remembers where its message is in the table of the
/// language it last looked up, so each call site searches once per language.
pub struct Slot {
    key: u64,
    /// The English singular of a plural message ("" otherwise).
    one: &'static str,
    /// The English text (the plural form for a plural message).
    en: &'static str,
    kind: Kind,
    /// 0 = not looked up yet; otherwise `(language + 1) << 24 | index` ([`MISSING`] = no entry).
    cell: AtomicU32,
}

const MISSING: u32 = 0x00ff_ffff;

enum Found {
    En,
    Tr(Lang, &'static Entry),
    Pseudo,
}

impl Slot {
    #[doc(hidden)]
    pub const fn new(key: u64, one: &'static str, en: &'static str, kind: Kind) -> Slot {
        Slot {
            key,
            one,
            en,
            kind,
            cell: AtomicU32::new(0),
        }
    }

    /// The English text of this call site.
    pub const fn english(&self) -> &'static str {
        self.en
    }

    #[inline]
    fn found(&'static self) -> Found {
        let c = CURRENT.load(Relaxed);
        if c == 0 {
            return Found::En;
        }
        self.found_in(c)
    }

    #[inline(never)]
    fn found_in(&'static self, c: u8) -> Found {
        let local = LOCAL.with(Cell::get);
        let lang = if c == THREAD {
            if local.lang == THREAD {
                BASE.load(Relaxed)
            } else {
                local.lang
            }
        } else {
            c
        };
        if lang == 0 || local.force_en {
            return Found::En;
        }
        if lang == Lang::Pseudo as u8 {
            return Found::Pseudo;
        }
        let Some(set) = SET.get() else {
            return Found::En;
        };
        let table = &set.tables[usize::from(lang)];
        let tag = u32::from(lang) + 1;
        let cached = self.cell.load(Relaxed);
        let idx = if cached >> 24 == tag {
            cached & MISSING
        } else {
            let idx = table
                .keys
                .binary_search(&self.key)
                .ok()
                .and_then(|i| u32::try_from(i).ok())
                .filter(|i| *i < MISSING)
                .unwrap_or(MISSING);
            self.cell.store(tag << 24 | idx, Relaxed);
            idx
        };
        if idx == MISSING {
            return Found::En;
        }
        let Some(entry) = table.entries.get(idx as usize) else {
            return Found::En;
        };
        let lang = Lang::from_u8(lang);
        match self.kind {
            Kind::Plain => Found::Tr(lang, entry),
            _ if entry.reviewed => Found::Tr(lang, entry),
            Kind::Safety if local.modal > 0 => {
                LOCAL.with(|l| {
                    let mut v = l.get();
                    v.draft_used = true;
                    l.set(v);
                });
                Found::Tr(lang, entry)
            }
            _ => Found::En,
        }
    }

    /// Static text: the translation, or the English.
    #[doc(hidden)]
    pub fn get(&'static self) -> &'static str {
        match self.found() {
            Found::En => self.en,
            Found::Tr(_, e) => e.forms.text(),
            Found::Pseudo => pseudo::cached(self.key, 0, self.en),
        }
    }

    /// The template of a message with values, or `None` for English (the caller formats the English literal).
    #[doc(hidden)]
    pub fn template(&'static self) -> Option<&'static str> {
        match self.found() {
            Found::En => None,
            Found::Tr(_, e) => Some(e.forms.text()),
            Found::Pseudo => Some(pseudo::cached(self.key, 0, self.en)),
        }
    }

    /// The template of a plural message for the count `n`, or `None` for English. The category is the one of the
    /// language the template is in, never the installed language (M8).
    #[doc(hidden)]
    pub fn template_n(&'static self, n: u64) -> Option<&'static str> {
        match self.found() {
            Found::En => None,
            Found::Tr(lang, e) => match &e.forms {
                Forms::Plural(p) => Some(p[category(lang, n) as usize]).filter(|t| !t.is_empty()),
                Forms::Text(t) => Some(t),
            },
            Found::Pseudo => Some(if n == 1 {
                pseudo::cached(self.key, 1, self.one)
            } else {
                pseudo::cached(self.key, 2, self.en)
            }),
        }
    }
}

/// A count for [`trn!`].
pub trait Count {
    fn count(&self) -> u64;
}

macro_rules! count_unsigned {
    ($($t:ty),*) => {$(
        impl Count for $t {
            fn count(&self) -> u64 {
                u64::try_from(*self).unwrap_or(u64::MAX)
            }
        }
    )*};
}
count_unsigned!(u8, u16, u32, u64, usize);

impl Count for i32 {
    fn count(&self) -> u64 {
        u64::from(self.unsigned_abs())
    }
}

impl Count for i64 {
    fn count(&self) -> u64 {
        self.unsigned_abs()
    }
}

impl<T: Count + ?Sized> Count for &T {
    fn count(&self) -> u64 {
        (**self).count()
    }
}

/// Fills a translated template: `{name}` takes the argument of that name. One allocation: the length is counted
/// first, then the text is written into a `String` of exactly that capacity.
#[doc(hidden)]
pub fn render(t: &str, args: &[(&str, &dyn Display)]) -> String {
    struct Len(usize);
    impl fmt::Write for Len {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 += s.len();
            Ok(())
        }
    }
    let mut len = Len(0);
    let _ = fill(&mut len, t, args);
    let mut out = String::with_capacity(len.0);
    let _ = fill(&mut out, t, args);
    out
}

fn fill(w: &mut impl fmt::Write, t: &str, args: &[(&str, &dyn Display)]) -> fmt::Result {
    let mut rest = t;
    while let Some(open) = rest.find('{') {
        w.write_str(&rest[..open])?;
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let name = &after[..close];
                match args.iter().find(|(n, _)| *n == name) {
                    Some((_, v)) => write!(w, "{v}")?,
                    None => w.write_str(&rest[open..open + close + 2])?,
                }
                rest = &after[close + 1..];
            }
            None => {
                w.write_str(&rest[open..])?;
                rest = "";
            }
        }
    }
    w.write_str(rest)
}

// ---------- Safety surfaces (M7) ----------

/// The text of a modal safety surface: what is shown, and the English original when any of it is an unreviewed
/// draft (shown under it, same size and colour, after the caption [`DRAFT_CAPTION`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modal<T> {
    pub text: T,
    pub original: Option<T>,
}

/// Builds the text of a modal safety surface (a confirmation sheet or card). Inside `f`, a `tr!(safety, …)` whose
/// translation is a draft shows it, and `f` then runs again in English for the original. In English, or with every
/// safety entry reviewed, `f` runs once and there is no original.
pub fn modal<T>(mut f: impl FnMut() -> T) -> Modal<T> {
    if CURRENT.load(Relaxed) == 0 {
        return Modal {
            text: f(),
            original: None,
        };
    }
    let outer = LOCAL.with(|l| {
        let v = l.get();
        l.set(Local {
            modal: v.modal + 1,
            draft_used: false,
            ..v
        });
        v
    });
    let text = f();
    let used = LOCAL.with(|l| {
        let v = l.get();
        l.set(Local {
            modal: outer.modal,
            draft_used: outer.draft_used || v.draft_used,
            ..v
        });
        v.draft_used
    });
    let original = used.then(|| english(f));
    Modal { text, original }
}

/// The caption above the English original of a draft (English, like the original under it).
pub const DRAFT_CAPTION: &str = "Translation not reviewed yet. Original:";

/// Runs `f` with every lookup on this thread returning the English.
pub fn english<T>(f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            LOCAL.with(|l| {
                let mut v = l.get();
                v.force_en = self.0;
                l.set(v);
            });
        }
    }
    let prev = LOCAL.with(|l| {
        let mut v = l.get();
        let prev = v.force_en;
        v.force_en = true;
        l.set(v);
        prev
    });
    let _restore = Restore(prev);
    f()
}

// ---------- Compile-time checks used by the macros ----------

/// A static message (no values) contains no brace: it is never formatted, so a brace would show as typed.
#[doc(hidden)]
pub const fn __check_static(en: &str) {
    let b = en.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' || b[i] == b'}' {
            panic!("tr!: a message without values has no {{placeholder}} and no brace");
        }
        i += 1;
    }
}

/// Every `{name}` of `en` is one of `names`, every name is used, names are unique, and every placeholder has the one
/// allowed shape (`{` lower-case identifier `}`: no `{{`, no format spec, no positional `{}`).
#[doc(hidden)]
pub const fn __check_args(en: &str, names: &[&str]) {
    let b = en.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'}' {
            panic!("tr!: a stray `}}` in the message");
        }
        if b[i] == b'{' {
            let start = i + 1;
            let mut end = start;
            while end < b.len() && b[end] != b'}' {
                let c = b[end];
                if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') {
                    panic!(
                        "tr!: placeholders are `{{name}}` with a lower-case name: no `{{{{`, no format spec, no `{{}}`"
                    );
                }
                end += 1;
            }
            if end == b.len() {
                panic!("tr!: an unclosed `{{` in the message");
            }
            if end == start {
                panic!("tr!: positional `{{}}` is not allowed; name every value");
            }
            if !in_names(b, start, end, names) {
                panic!("tr!: the message has a `{{placeholder}}` with no value of that name");
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    let mut n = 0;
    while n < names.len() {
        if !uses(b, names[n].as_bytes()) {
            panic!("tr!: a value is given that the message does not use");
        }
        let mut m = n + 1;
        while m < names.len() {
            if same(names[n].as_bytes(), names[m].as_bytes()) {
                panic!("tr!: a value name is given twice");
            }
            m += 1;
        }
        n += 1;
    }
}

/// [`__check_args`] for both English forms of a plural message, which must both use `{n}`.
#[doc(hidden)]
pub const fn __check_plural(one: &str, other: &str, names: &[&str]) {
    if !uses(one.as_bytes(), b"n") || !uses(other.as_bytes(), b"n") {
        panic!("trn!: both English forms use {{n}}");
    }
    __check_args(one, names);
    __check_args(other, names);
}

const fn in_names(b: &[u8], start: usize, end: usize, names: &[&str]) -> bool {
    let mut n = 0;
    while n < names.len() {
        let name = names[n].as_bytes();
        if name.len() == end - start {
            let mut k = 0;
            while k < name.len() && name[k] == b[start + k] {
                k += 1;
            }
            if k == name.len() {
                return true;
            }
        }
        n += 1;
    }
    false
}

/// `{name}` occurs in `b`.
const fn uses(b: &[u8], name: &[u8]) -> bool {
    let mut i = 0;
    while i + name.len() + 1 < b.len() {
        if b[i] == b'{' && b[i + name.len() + 1] == b'}' {
            let mut k = 0;
            while k < name.len() && b[i + 1 + k] == name[k] {
                k += 1;
            }
            if k == name.len() {
                return true;
            }
        }
        i += 1;
    }
    false
}

const fn same(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

// ---------- The macros ----------

/// A translated message. The first argument (after the options) is the English text, a literal.
///
/// ```ignore
/// tr!("Settings")                                   // &'static str, no allocation
/// tr!(ctx = "menu", "View")                         // a context separates homonyms; part of the key
/// tr!(note = "Button. Keep it short.", "Save")      // a note for translators (extracted, no runtime cost)
/// tr!("Close “{host}”?", host = name)               // String (one allocation, like format!)
/// tr!(safety, "…")  tr!(button, "Paste")            // safety surfaces (review M7)
/// ```
///
/// Checked when compiling: the text is a literal; a message without values has no brace; every `{name}` has exactly
/// one value of that name and every value is used; no positional `{}` or format specs.
#[macro_export]
macro_rules! tr {
    (safety, $($rest:tt)+) => { $crate::__tr!([Safety] [""] $($rest)+) };
    (button, $($rest:tt)+) => { $crate::__tr!([Button] [""] $($rest)+) };
    ($($rest:tt)+) => { $crate::__tr!([Plain] [""] $($rest)+) };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __tr {
    ([$k:ident] [$c:expr] ctx = $ctx:literal, $($rest:tt)+) => { $crate::__tr!([$k] [$ctx] $($rest)+) };
    ([$k:ident] [$c:expr] note = $note:literal, $($rest:tt)+) => { $crate::__tr!([$k] [$c] $($rest)+) };
    ([$k:ident] [$c:expr] $en:literal $(,)?) => {{
        const _: () = $crate::__check_static($en);
        static SLOT: $crate::Slot = $crate::Slot::new($crate::key($c, "", $en), "", $en, $crate::Kind::$k);
        SLOT.get()
    }};
    ([$k:ident] [$c:expr] $en:literal, $($name:ident = $val:expr),+ $(,)?) => {{
        const _: () = $crate::__check_args($en, &[$(::core::stringify!($name)),+]);
        static SLOT: $crate::Slot = $crate::Slot::new($crate::key($c, "", $en), "", $en, $crate::Kind::$k);
        match ($(&$val,)+) {
            ($($name,)+) => match SLOT.template() {
                ::core::option::Option::None => ::std::format!($en, $($name = $name),+),
                ::core::option::Option::Some(t) => $crate::render(
                    t,
                    &[$((::core::stringify!($name), $name as &dyn ::core::fmt::Display)),+],
                ),
            },
        }
    }};
}

/// A message whose words depend on a count `n` (CLDR plural categories; review M3: one counted value per message).
///
/// ```ignore
/// trn!(n = lines, one = "{n} line", other = "{n} lines")
/// trn!(safety, n = k, one = "…{n}…{host}…", other = "…{n}…{host}…", host = h)
/// ```
///
/// English: `one` when `n == 1`, `other` otherwise (the code it replaces). Both forms use `{n}` and the same values.
#[macro_export]
macro_rules! trn {
    (safety, $($rest:tt)+) => { $crate::__trn!([Safety] [""] $($rest)+) };
    ($($rest:tt)+) => { $crate::__trn!([Plain] [""] $($rest)+) };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __trn {
    ([$k:ident] [$c:expr] ctx = $ctx:literal, $($rest:tt)+) => { $crate::__trn!([$k] [$ctx] $($rest)+) };
    ([$k:ident] [$c:expr] note = $note:literal, $($rest:tt)+) => { $crate::__trn!([$k] [$c] $($rest)+) };
    ([$k:ident] [$c:expr] n = $n:expr, one = $one:literal, other = $other:literal $(, $name:ident = $val:expr)* $(,)?) => {{
        const _: () = $crate::__check_plural($one, $other, &["n" $(, ::core::stringify!($name))*]);
        static SLOT: $crate::Slot = $crate::Slot::new($crate::key($c, $one, $other), $one, $other, $crate::Kind::$k);
        match (&$n, $(&$val,)*) {
            (n, $($name,)*) => {
                let count = $crate::Count::count(n);
                match SLOT.template_n(count) {
                    ::core::option::Option::None => if count == 1 {
                        ::std::format!($one, n = n $(, $name = $name)*)
                    } else {
                        ::std::format!($other, n = n $(, $name = $name)*)
                    },
                    ::core::option::Option::Some(t) => $crate::render(
                        t,
                        &[("n", n as &dyn ::core::fmt::Display) $(, (::core::stringify!($name), $name as &dyn ::core::fmt::Display))*],
                    ),
                }
            }
        }
    }};
}
