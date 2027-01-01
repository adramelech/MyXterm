//! `cargo xtask l10n …`: the UI translations' source index, checks and migration gate (APP-111, issue #305; design
//! `docs/design/UI_I18N.md` and its review outcome).
//!
//! - `extract [--check]`: every `tr!`/`trn!` of `apps/desktop/src` into `l10n/app/source.toml` (sorted by key, files
//!   without line numbers, so parallel branches merge cleanly; review M4).
//! - `check [--untrusted-base <git-ref>]`: the index is current; every catalog entry passes the build's checks
//!   (placeholders, plural forms, protected words, characters, key); short text has a context (M3); no two buttons of
//!   one file share a translation (M7); only the desktop depends on `myxterm-l10n` (M1); no translated text is copied
//!   into a `SharedString` (M5). With a base, a change from an untrusted fork may not add or change `reviewed` or
//!   `approved_by` (M7).
//! - `audit`: the files of `l10n/migrated.txt` have no bare UI text (M10).
//! - `status`: per language, how much is translated, reviewed, draft and stale.
//! - `carry <old-key> <new-key>`: an English edit that keeps the meaning moves the translations (M3).
//!
//! Source is read with `proc-macro2`'s lexer (no expansion, no type information): a deterministic, syntactic check.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use proc_macro2::{Delimiter, TokenStream, TokenTree};

#[path = "../../crates/l10n/src/shared.rs"]
mod shared;

#[path = "l10n_style.rs"]
mod style;

const SRC_DIR: &str = "apps/desktop/src";
const SOURCE: &str = "l10n/app/source.toml";
const MIGRATED: &str = "l10n/migrated.txt";
/// The one crate that may depend on the translations (review M1).
const ONLY_USER: &str = "myxterm-desktop";
/// The marker that exempts one literal from the audit, with a reason after it.
const NOT_UI: &str = "l10n: not-ui";

pub fn run(root: &Path, args: &[&str]) -> Result<String, String> {
    match args {
        ["extract"] => extract(root, false),
        ["extract", "--check"] => extract(root, true),
        ["check", flags @ ..] => {
            let (mut strict, mut base) = (false, None);
            let mut it = flags.iter();
            while let Some(f) = it.next() {
                match *f {
                    "--strict" => strict = true,
                    "--untrusted-base" => base = Some(*it.next().ok_or("--untrusted-base needs a git ref")?),
                    other => return Err(format!("check: unknown argument {other:?}")),
                }
            }
            check(root, base, strict)
        }
        ["audit"] => audit(root),
        ["status"] => status(root),
        ["carry", old, new] => carry(root, old, new),
        ["fmt"] => fmt(root),
        _ => Err("usage: cargo xtask l10n extract [--check] | check [--strict] [--untrusted-base <git-ref>] | audit | status | \
                  carry <old-key> <new-key> | fmt"
            .into()),
    }
}

// ---------- Scanning source ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Msg {
    pub kind: &'static str,
    pub ctx: String,
    pub note: String,
    /// `src` (no plural forms) or (`src_one`, `src_other`).
    pub src: Src,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Src {
    One(String),
    Plural(String, String),
}

impl Msg {
    pub fn key(&self) -> u64 {
        match &self.src {
            Src::One(s) => shared::key(&self.ctx, "", s),
            Src::Plural(o, t) => shared::key(&self.ctx, o, t),
        }
    }
    fn english(&self) -> &str {
        match &self.src {
            Src::One(s) | Src::Plural(_, s) => s,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub line: usize,
    pub what: String,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub msgs: Vec<Msg>,
    /// Bare UI-looking literals outside `tr!` (M10).
    pub bare: Vec<Finding>,
    /// Translated text copied into a `SharedString` (M5).
    pub copies: Vec<Finding>,
    /// `tr!`/`trn!` calls this scanner could not read.
    pub errors: Vec<Finding>,
}

/// Macros whose literals are never UI: tests, panics, logs, compile-time text.
const NOT_UI_MACROS: [&str; 24] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "panic",
    "unreachable",
    "todo",
    "unimplemented",
    "trace",
    "debug",
    "info",
    "warn",
    "error",
    "log",
    "concat",
    "include_str",
    "include_bytes",
    "env",
    "option_env",
    "stringify",
    "matches",
    "compile_error",
];

/// Methods whose arguments are never UI: element ids, selectors, key contexts, panic messages, process arguments.
const NOT_UI_METHODS: [&str; 10] = [
    "expect",
    "expect_err",
    "id",
    "debug_selector",
    "key_context",
    "font_family",
    "arg",
    "args",
    "env",
    "var",
];

pub fn scan(text: &str) -> Result<Scan, String> {
    let ts = TokenStream::from_str(text).map_err(|e| format!("not Rust: {e}"))?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Scan::default();
    walk(ts, false, false, &lines, &mut out);
    Ok(out)
}

fn walk(ts: TokenStream, in_test: bool, not_ui: bool, lines: &[&str], out: &mut Scan) {
    let toks: Vec<TokenTree> = ts.into_iter().collect();
    let mut pending_test = false;
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            // Attributes: `#[cfg(test)]` / `#[test]` mark the next item; nothing inside an attribute is UI.
            TokenTree::Punct(p) if p.as_char() == '#' => {
                let mut j = i + 1;
                if matches!(toks.get(j), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
                    j += 1;
                }
                if let Some(TokenTree::Group(g)) = toks.get(j)
                    && g.delimiter() == Delimiter::Bracket
                {
                    let a = g.stream().to_string().replace(' ', "");
                    if a == "test"
                        || a == "cfg(test)"
                        || a.starts_with("cfg(all(test")
                        || a.ends_with("::test")
                    {
                        pending_test = true;
                    }
                    i = j + 1;
                    continue;
                }
            }
            TokenTree::Punct(p) if p.as_char() == ';' => pending_test = false,
            TokenTree::Ident(id) => {
                let name = id.to_string();
                let bang =
                    matches!(toks.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!');
                if bang && let Some(TokenTree::Group(g)) = toks.get(i + 2) {
                    if name == "tr" || name == "trn" {
                        if !in_test {
                            match read_call(&name, g.stream()) {
                                Ok(m) => out.msgs.push(m),
                                Err(e) => out.errors.push(Finding {
                                    line: id.span().start().line,
                                    what: e,
                                }),
                            }
                        }
                    } else if name == "macro_rules" {
                        // A macro's own body is a pattern, not text.
                    } else {
                        let quiet = not_ui || NOT_UI_MACROS.contains(&name.as_str());
                        // `#[cfg(test)] thread_local! { … }` is an item of its own: what follows is no test.
                        let test_item = pending_test && g.delimiter() == Delimiter::Brace;
                        walk(g.stream(), in_test || test_item, quiet, lines, out);
                        if test_item {
                            pending_test = false;
                        }
                    }
                    i += 3;
                    continue;
                }
                // `SharedString::from(… tr!(…) …)` (M5).
                if name == "SharedString"
                    && !in_test
                    && let [
                        TokenTree::Punct(a),
                        TokenTree::Punct(b),
                        TokenTree::Ident(f),
                        TokenTree::Group(g),
                    ] = toks.get(i + 1..i + 5).unwrap_or(&[])
                    && a.as_char() == ':'
                    && b.as_char() == ':'
                    && f == "from"
                    && has_tr(g.stream())
                {
                    out.copies.push(Finding {
                        line: id.span().start().line,
                        what: "SharedString::from(tr!(…)) copies the text: use SharedString::new_static".into(),
                    });
                }
                // `.expect("…")`, `.id("…")` …
                if NOT_UI_METHODS.contains(&name.as_str())
                    && let Some(TokenTree::Group(g)) = toks.get(i + 1)
                    && g.delimiter() == Delimiter::Parenthesis
                {
                    walk(g.stream(), in_test, true, lines, out);
                    i += 2;
                    continue;
                }
            }
            TokenTree::Group(g) => {
                let test_body = pending_test && g.delimiter() == Delimiter::Brace;
                walk(g.stream(), in_test || test_body, not_ui, lines, out);
                if test_body {
                    pending_test = false;
                }
            }
            TokenTree::Literal(l) => {
                if !in_test
                    && !not_ui
                    && let Some(v) = string_value(&l.to_string())
                    && looks_like_ui(&v)
                {
                    let line = l.span().start().line;
                    let marked =
                        |n: usize| n >= 1 && lines.get(n - 1).is_some_and(|t| t.contains(NOT_UI));
                    let above = line >= 2
                        && lines.get(line - 2).is_some_and(|t| {
                            t.trim_start().starts_with("//") && t.contains(NOT_UI)
                        });
                    if !marked(line) && !above {
                        out.bare.push(Finding { line, what: v });
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
}

fn has_tr(ts: TokenStream) -> bool {
    let toks: Vec<TokenTree> = ts.into_iter().collect();
    toks.iter().enumerate().any(|(i, t)| match t {
        TokenTree::Ident(id) => {
            (id == "tr" || id == "trn")
                && matches!(toks.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
        }
        TokenTree::Group(g) => has_tr(g.stream()),
        _ => false,
    })
}

/// Text that reads as words for a person: two words with lower-case letters, or one capitalised word.
pub fn looks_like_ui(s: &str) -> bool {
    if s.contains("://") || s.starts_with('/') || s.starts_with("\\\\") {
        return false;
    }
    // Placeholders are not words.
    let mut plain = String::with_capacity(s.len());
    let mut depth = 0u32;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => plain.push(c),
            _ => {}
        }
    }
    let words = plain
        .split_whitespace()
        .filter(|w| {
            w.chars().filter(|c| c.is_alphabetic()).count() >= 2
                && w.chars().any(char::is_lowercase)
        })
        .count();
    if words >= 2 {
        return true;
    }
    let mut c = s.chars();
    c.next().is_some_and(char::is_uppercase)
        && s.chars().count() >= 3
        && c.all(|c| c.is_lowercase() || c == '\u{2026}' || c == '.' || c == '?' || c == '!')
}

/// Reads one `tr!(…)` / `trn!(…)` call.
fn read_call(name: &str, ts: TokenStream) -> Result<Msg, String> {
    // Split the arguments at top-level commas.
    let mut args: Vec<Vec<TokenTree>> = vec![Vec::new()];
    for t in ts {
        match &t {
            TokenTree::Punct(p) if p.as_char() == ',' => args.push(Vec::new()),
            _ => args.last_mut().expect("one").push(t),
        }
    }
    args.retain(|a| !a.is_empty());
    let mut it = args.into_iter().peekable();
    let mut kind = "plain";
    if let Some([TokenTree::Ident(k)]) = it.peek().map(Vec::as_slice)
        && (k == "safety" || k == "button")
    {
        kind = if k == "safety" { "safety" } else { "button" };
        it.next();
    }
    let (mut ctx, mut note) = (String::new(), String::new());
    let mut named: BTreeMap<String, String> = BTreeMap::new();
    let mut first: Option<String> = None;
    for a in it {
        match a.as_slice() {
            [TokenTree::Ident(n), TokenTree::Punct(eq), rest @ ..] if eq.as_char() == '=' => {
                let lit = match rest {
                    [TokenTree::Literal(l)] => string_value(&l.to_string()),
                    _ => None,
                };
                match (n.to_string().as_str(), lit) {
                    ("ctx", Some(v)) => ctx = v,
                    ("note", Some(v)) => note = v,
                    (k, Some(v)) if name == "trn" && (k == "one" || k == "other") => {
                        named.insert(k.to_string(), v);
                    }
                    _ => {}
                }
            }
            [TokenTree::Literal(l)] if first.is_none() => first = string_value(&l.to_string()),
            _ => {}
        }
    }
    let src = if name == "tr" {
        Src::One(first.ok_or("tr! without a literal text")?)
    } else {
        match (named.remove("one"), named.remove("other")) {
            (Some(o), Some(t)) => Src::Plural(o, t),
            _ => return Err("trn! without `one` and `other` literals".into()),
        }
    };
    Ok(Msg {
        kind,
        ctx,
        note,
        src,
    })
}

/// The value of a string literal token (`"…"` or `r#"…"#`), `None` for anything else.
pub fn string_value(lit: &str) -> Option<String> {
    if let Some(raw) = lit.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let body = raw.get(hashes + 1..raw.len().checked_sub(hashes + 1)?)?;
        return raw[hashes..].starts_with('"').then(|| body.to_string());
    }
    let body = lit.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut c = body.chars().peekable();
    while let Some(ch) = c.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match c.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            'x' => {
                let h: String = [c.next()?, c.next()?].iter().collect();
                out.push(char::from(u8::from_str_radix(&h, 16).ok()?));
            }
            'u' => {
                c.next().filter(|b| *b == '{')?;
                let mut h = String::new();
                loop {
                    match c.next()? {
                        '}' => break,
                        '_' => {}
                        d => h.push(d),
                    }
                }
                out.push(char::from_u32(u32::from_str_radix(&h, 16).ok()?)?);
            }
            // A line continuation: the newline and the leading white space of the next line go.
            '\n' | '\r' => {
                while c.peek().is_some_and(|d| d.is_whitespace()) {
                    c.next();
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn rust_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))? {
            let p = e.map_err(|e| e.to_string())?.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Every message of the app, by key, with the files using it, and the call-site count.
struct Index {
    msgs: BTreeMap<u64, (Msg, BTreeSet<String>, usize)>,
    copies: Vec<String>,
}

fn index(root: &Path) -> Result<Index, String> {
    let mut msgs: BTreeMap<u64, (Msg, BTreeSet<String>, usize)> = BTreeMap::new();
    let mut problems = Vec::new();
    let mut copies = Vec::new();
    for f in rust_files(&root.join(SRC_DIR))? {
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let name = rel(root, &f);
        let s = scan(&text).map_err(|e| format!("{name}: {e}"))?;
        for e in s.errors {
            problems.push(format!("{name}:{}: {}", e.line, e.what));
        }
        for c in s.copies {
            copies.push(format!("{name}:{}: {}", c.line, c.what));
        }
        for m in s.msgs {
            let k = m.key();
            let e = msgs
                .entry(k)
                .or_insert_with(|| (m.clone(), BTreeSet::new(), 0));
            if e.0.kind != m.kind || e.0.src != m.src {
                problems.push(format!(
                    "{name}: {:?} is used as {} and as {}: one message, one kind",
                    m.english(),
                    e.0.kind,
                    m.kind
                ));
            }
            if e.0.note.is_empty() {
                e.0.note = m.note.clone();
            }
            e.1.insert(name.clone());
            e.2 += 1;
        }
    }
    if problems.is_empty() {
        Ok(Index { msgs, copies })
    } else {
        Err(problems.join("\n"))
    }
}

fn q(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn source_text(ix: &Index) -> String {
    let mut o = String::from(
        "# Generated by `cargo xtask l10n extract`: every message of the app (apps/desktop/src), sorted by key. Do not\n\
         # edit; CI fails when it is out of date. Translations go in the language files beside it (l10n/README.md).\n",
    );
    for (k, (m, files, _)) in &ix.msgs {
        let _ = write!(o, "\n[msg.{}]\nkind = {}\n", shared::key_hex(*k), q(m.kind));
        if !m.ctx.is_empty() {
            let _ = writeln!(o, "ctx = {}", q(&m.ctx));
        }
        if !m.note.is_empty() {
            let _ = writeln!(o, "note = {}", q(&m.note));
        }
        match &m.src {
            Src::One(s) => {
                let _ = writeln!(o, "src = {}", q(s));
            }
            Src::Plural(a, b) => {
                let _ = writeln!(o, "src_one = {}\nsrc_other = {}", q(a), q(b));
            }
        }
        let files: Vec<String> = files.iter().map(|f| q(f)).collect();
        let _ = writeln!(o, "files = [{}]", files.join(", "));
    }
    o
}

fn extract(root: &Path, check_only: bool) -> Result<String, String> {
    let ix = index(root)?;
    let want = source_text(&ix);
    let path = root.join(SOURCE);
    let have = std::fs::read_to_string(&path).unwrap_or_default();
    if check_only {
        return if have == want {
            Ok(format!("{SOURCE} is current ({} messages)", ix.msgs.len()))
        } else {
            Err(format!(
                "{SOURCE} is out of date: run `cargo xtask l10n extract` and commit it"
            ))
        };
    }
    if have != want {
        std::fs::write(&path, &want).map_err(|e| format!("{SOURCE}: {e}"))?;
    }
    Ok(format!("{SOURCE}: {} messages", ix.msgs.len()))
}

// ---------- Catalogs ----------

struct Catalog {
    code: &'static str,
    header: String,
    language: toml::Table,
    msgs: BTreeMap<String, toml::Table>,
}

fn catalog_path(root: &Path, code: &str) -> PathBuf {
    root.join(format!("l10n/app/{code}.toml"))
}

fn read_catalog(root: &Path, code: &'static str) -> Result<Catalog, String> {
    let path = catalog_path(root, code);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_catalog(code, &text)
}

fn parse_catalog(code: &'static str, text: &str) -> Result<Catalog, String> {
    // Everything before the first entry (comments and `[language]`) is kept as written.
    let header = match text.find("\n[msg.") {
        Some(i) => text[..i].trim_end().to_string(),
        None => text.trim_end().to_string(),
    };
    let t: toml::Table = text.parse().map_err(|e| format!("{code}.toml: {e}"))?;
    let language = t
        .get("language")
        .and_then(toml::Value::as_table)
        .cloned()
        .ok_or_else(|| format!("{code}.toml: no [language]"))?;
    let mut msgs = BTreeMap::new();
    if let Some(m) = t.get("msg").and_then(toml::Value::as_table) {
        for (k, v) in m {
            let v = v
                .as_table()
                .ok_or_else(|| format!("{code}.toml: [msg.{k}] is not a table"))?;
            msgs.insert(k.clone(), v.clone());
        }
    }
    Ok(Catalog {
        code,
        header,
        language,
        msgs,
    })
}

/// The canonical form of a catalog: the header and `[language]` as written, then the entries sorted by key, their
/// fields in one order.
fn catalog_text(c: &Catalog) -> String {
    let mut o = c.header.clone();
    o.push('\n');
    const ORDER: [&str; 13] = [
        "ctx",
        "src",
        "src_one",
        "src_other",
        "tgt",
        "tgt_one",
        "tgt_few",
        "tgt_many",
        "tgt_other",
        "draft",
        "reviewed",
        "carried_from",
        "comment",
    ];
    for (k, m) in &c.msgs {
        let _ = write!(o, "\n[msg.{k}]\n");
        for f in ORDER {
            if let Some(v) = m.get(f) {
                let _ = writeln!(o, "{f} = {v}");
            }
        }
    }
    o
}

/// The problems of one catalog entry, as the build would find them, plus the key check against `src`.
fn entry_problems(code: &str, hex: &str, m: &toml::Table) -> Vec<String> {
    let s = |k: &str| m.get(k).and_then(toml::Value::as_str);
    let mut out = Vec::new();
    let ctx = s("ctx").unwrap_or("");
    let same_set = |a: &str, b: &str| -> Result<(), String> {
        let mut pa = shared::placeholders(a)?;
        let mut pb = shared::placeholders(b)?;
        pa.sort_unstable();
        pb.sort_unstable();
        if pa == pb {
            Ok(())
        } else {
            Err(format!("placeholders {pb:?}, the English has {pa:?}"))
        }
    };
    let text_ok = |src: &str, t: &str| -> Result<(), String> {
        same_set(src, t)?;
        shared::protected_kept(src, t)?;
        if let Some(c) = t.chars().find(|c| shared::bad_char(*c)) {
            return Err(format!("forbidden character U+{:04X}", c as u32));
        }
        if t.trim().is_empty() {
            return Err("empty translation".into());
        }
        if t.ends_with('\u{2026}') != src.ends_with('\u{2026}')
            && t.ends_with("...") != src.ends_with("...")
        {
            return Err(
                "an ellipsis added or dropped (it means \"asks for more\" on a button)".into(),
            );
        }
        Ok(())
    };
    let key = if let Some(src) = s("src") {
        if let Some(t) = s("tgt")
            && let Err(e) = text_ok(src, t)
        {
            out.push(e);
        }
        shared::key(ctx, "", src)
    } else if let (Some(one), Some(other)) = (s("src_one"), s("src_other")) {
        let cats = shared::categories(code);
        for cat in ["one", "few", "many", "other"] {
            match (
                m.get(&format!("tgt_{cat}")).and_then(toml::Value::as_str),
                cats.contains(&cat),
            ) {
                (Some(t), true) => {
                    if let Err(e) = text_ok(other, t) {
                        out.push(format!("tgt_{cat}: {e}"));
                    }
                }
                (Some(_), false) => out.push(format!("`tgt_{cat}` is not a plural form of {code}")),
                (None, true) if cats.iter().any(|c| m.contains_key(&format!("tgt_{c}"))) => {
                    out.push(format!("`tgt_{cat}` is missing"));
                }
                _ => {}
            }
        }
        if m.contains_key("tgt") {
            out.push("a plural entry has `tgt`".into());
        }
        shared::key(ctx, one, other)
    } else {
        out.push("no `src` and no `src_one` + `src_other`".into());
        return out;
    };
    if shared::key_hex(key) != hex {
        out.push(format!("the key of this `src` is {}", shared::key_hex(key)));
    }
    if let Some(d) = s("draft")
        && d != "machine"
        && d != "human"
    {
        out.push(format!("draft = {d:?}: \"machine\" or \"human\""));
    }
    out
}

fn tgt_of(m: &toml::Table) -> Vec<String> {
    ["tgt", "tgt_one", "tgt_few", "tgt_many", "tgt_other"]
        .iter()
        .filter_map(|k| m.get(*k).and_then(toml::Value::as_str).map(str::to_string))
        .collect()
}

fn check(root: &Path, untrusted_base: Option<&str>, strict: bool) -> Result<String, String> {
    let mut fail = Vec::new();
    let mut notes = Vec::new();
    let ix = index(root)?;
    if std::fs::read_to_string(root.join(SOURCE)).unwrap_or_default() != source_text(&ix) {
        fail.push(format!(
            "{SOURCE} is out of date: run `cargo xtask l10n extract`"
        ));
    }
    // M5.
    fail.extend(ix.copies.iter().cloned());
    // M3: short text without a context, used at more than one call site.
    for (m, files, sites) in ix.msgs.values() {
        let words = m.english().split_whitespace().count();
        if words <= 2 && m.ctx.is_empty() && *sites > 1 {
            fail.push(format!(
                "{:?} ({}) is one or two words, used at {sites} call sites, with no `ctx`: say which meaning (review M3)",
                m.english(),
                files.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    // Catalogs.
    for code in &shared::CODES[1..] {
        let c = read_catalog(root, code)?;
        if c.language.get("code").and_then(toml::Value::as_str) != Some(code) {
            fail.push(format!("{code}.toml: [language] code is not {code:?}"));
        }
        let text = std::fs::read_to_string(catalog_path(root, code)).unwrap_or_default();
        if text != catalog_text(&c) {
            fail.push(format!(
                "{code}.toml is not in canonical order (sorted keys, one field order): run `cargo xtask l10n fmt`"
            ));
        }
        let mut stale = 0;
        // M7: two buttons in one file with the same words.
        let mut buttons: BTreeMap<(String, String), String> = BTreeMap::new();
        for (hex, m) in &c.msgs {
            for p in entry_problems(code, hex, m) {
                fail.push(format!("{code}.toml [msg.{hex}]: {p}"));
            }
            let Some(k) = u64::from_str_radix(hex, 16)
                .ok()
                .and_then(|k| ix.msgs.get(&k))
            else {
                stale += 1;
                continue;
            };
            if k.0.kind == "button" {
                for t in tgt_of(m) {
                    for f in &k.1 {
                        if let Some(other) = buttons.insert((f.clone(), t.clone()), hex.clone())
                            && other != *hex
                        {
                            fail.push(format!(
                                "{code}.toml: [msg.{other}] and [msg.{hex}] are two buttons of {f} that both say {t:?}"
                            ));
                        }
                    }
                }
            }
        }
        // Style checks (`l10n_style`): the error-level ones always fail; the warnings are only counted (`--strict` lists them).
        let joined: Vec<(String, &Msg, &toml::Table)> = c
            .msgs
            .iter()
            .filter_map(|(hex, m)| {
                let k = u64::from_str_radix(hex, 16)
                    .ok()
                    .and_then(|k| ix.msgs.get(&k))?;
                Some((hex.clone(), &k.0, m))
            })
            .collect();
        let entries: Vec<style::Entry<'_>> = joined
            .iter()
            .map(|(hex, msg, m)| style::Entry {
                hex,
                kind: msg.kind,
                ctx: &msg.ctx,
                src: msg.english(),
                tgts: tgt_of(m),
                has_comment: m.contains_key("comment"),
            })
            .collect();
        let mut style_errors: Vec<String> = style::glossary_problems(&entries)
            .into_iter()
            .map(|p| format!("{code}.toml {p}"))
            .collect();
        let mut spacing = Vec::new();
        if *code == "zh-CN" {
            for e in &entries {
                for t in &e.tgts {
                    let z = style::zh_problems(t, style::is_search_words(e.ctx));
                    for p in z.punct.iter().chain(&z.quotes) {
                        style_errors.push(format!("{code}.toml [msg.{}] {t:?}: {p}", e.hex));
                    }
                    for p in &z.spacing {
                        spacing.push(format!("{code}.toml [msg.{}] {t:?}: {p}", e.hex));
                    }
                }
            }
        }
        fail.extend(style_errors);
        if !spacing.is_empty() {
            notes.push(format!(
                "{code}: {} warnings: no space between Han and Latin or digits",
                spacing.len()
            ));
            if strict {
                notes.extend(spacing);
            }
        }
        let long = style::length_warnings(&entries);
        if !long.is_empty() {
            notes.push(format!(
                "{code}: {} warnings: a button or menu item over 160% of the English and over 12 characters",
                long.len()
            ));
            if strict {
                notes.extend(long);
            }
        }
        if stale > 0 {
            notes.push(format!(
                "{code}: {stale} stale entries (English shows; `cargo xtask l10n status`)"
            ));
        }
    }
    // M1.
    fail.extend(only_desktop_depends(root)?);
    // M7: an untrusted change may not mark text reviewed.
    if let Some(base) = untrusted_base {
        fail.extend(no_new_review(root, base)?);
    }
    if fail.is_empty() {
        notes.insert(0, format!("l10n check: ok ({} messages)", ix.msgs.len()));
        Ok(notes.join("\n"))
    } else {
        Err(fail.join("\n"))
    }
}

/// Review M1: no crate but the desktop depends on `myxterm-l10n` (directly; `deny.toml` checks the whole graph).
fn only_desktop_depends(root: &Path) -> Result<Vec<String>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = std::process::Command::new(cargo)
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata: {e}"))?;
    Ok(users(&v))
}

fn users(meta: &serde_json::Value) -> Vec<String> {
    let mut bad = Vec::new();
    for p in meta["packages"].as_array().into_iter().flatten() {
        let name = p["name"].as_str().unwrap_or("");
        let uses = p["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["name"] == "myxterm-l10n" && d["kind"].is_null());
        if uses && name != ONLY_USER {
            bad.push(format!(
                "{name} depends on myxterm-l10n: only {ONLY_USER} may (review M1: no translated text in files, logs, \
                 wire data or CLI output)"
            ));
        }
    }
    bad
}

/// `reviewed` and `approved_by` set or changed relative to `base` (a fork's PR may not; the maintainer's commits do).
fn no_new_review(root: &Path, base: &str) -> Result<Vec<String>, String> {
    let mut bad = Vec::new();
    for code in &shared::CODES[1..] {
        let now = read_catalog(root, code)?;
        let old = std::process::Command::new("git")
            .args(["show", &format!("{base}:l10n/app/{code}.toml")])
            .current_dir(root)
            .output()
            .map_err(|e| format!("git show: {e}"))?;
        let old = if old.status.success() {
            parse_catalog(code, &String::from_utf8_lossy(&old.stdout))?
        } else {
            Catalog {
                code,
                header: String::new(),
                language: toml::Table::new(),
                msgs: BTreeMap::new(),
            }
        };
        bad.extend(review_changes(&old, &now));
    }
    Ok(bad)
}

fn review_changes(old: &Catalog, now: &Catalog) -> Vec<String> {
    let mut bad = Vec::new();
    let code = now.code;
    if old.language.get("approved_by") != now.language.get("approved_by")
        && now
            .language
            .get("approved_by")
            .and_then(toml::Value::as_str)
            .is_some_and(|s| !s.is_empty())
    {
        bad.push(format!(
            "{code}.toml: approved_by changed; only the maintainer sets it"
        ));
    }
    if old.language.get("offered") != now.language.get("offered") {
        bad.push(format!(
            "{code}.toml: offered changed; only the maintainer sets it"
        ));
    }
    for (k, m) in &now.msgs {
        let r = m.get("reviewed");
        let o = old.msgs.get(k);
        let was = o.and_then(|o| o.get("reviewed"));
        let tgt_changed = o.map(tgt_of) != Some(tgt_of(m));
        if r.is_some() && (r != was || tgt_changed) {
            bad.push(format!(
                "{code}.toml [msg.{k}]: reviewed set, or its translation changed while reviewed; only the maintainer \
                 marks text reviewed"
            ));
        }
    }
    bad
}

// ---------- Audit, status, carry ----------

fn audit(root: &Path) -> Result<String, String> {
    let list =
        std::fs::read_to_string(root.join(MIGRATED)).map_err(|e| format!("{MIGRATED}: {e}"))?;
    let files: Vec<&str> = list
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    let mut bad = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(root.join(f)).map_err(|e| format!("{f}: {e}"))?;
        let s = scan(&text).map_err(|e| format!("{f}: {e}"))?;
        for b in s.bare {
            bad.push(format!(
                "{f}:{}: {:?} looks like UI text outside tr!: wrap it, or mark the line `// {NOT_UI} <reason>`",
                b.line, b.what
            ));
        }
    }
    let total = rust_files(&root.join(SRC_DIR))?.len();
    if bad.is_empty() {
        Ok(format!(
            "l10n audit: ok, {} of {total} files of {SRC_DIR} migrated",
            files.len()
        ))
    } else {
        Err(bad.join("\n"))
    }
}

fn status(root: &Path) -> Result<String, String> {
    let ix = index(root)?;
    let total = ix.msgs.len();
    let mut o = format!(
        "{total} messages in the app\n\nlang     offered  approved  translated  reviewed  draft  stale\n"
    );
    for code in &shared::CODES[1..] {
        let c = read_catalog(root, code)?;
        let (mut tr, mut rev, mut draft, mut stale) = (0, 0, 0, 0);
        for (hex, m) in &c.msgs {
            let live = u64::from_str_radix(hex, 16)
                .ok()
                .is_some_and(|k| ix.msgs.contains_key(&k));
            if !live {
                stale += 1;
                continue;
            }
            if tgt_of(m).is_empty() {
                continue;
            }
            tr += 1;
            if m.get("reviewed").is_some() {
                rev += 1;
            } else if m.get("draft").is_some() {
                draft += 1;
            }
        }
        let offered = c
            .language
            .get("offered")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        let approved = c
            .language
            .get("approved_by")
            .and_then(toml::Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let pct = (tr * 100_usize).checked_div(total).unwrap_or(0);
        let _ = writeln!(
            o,
            "{code:<8} {:<8} {:<9} {tr:>5} ({pct:>3}%) {rev:>8} {draft:>6} {stale:>6}",
            if offered { "yes" } else { "no" },
            if approved { "yes" } else { "no" },
        );
    }
    Ok(o)
}

/// Rewrites every catalog in its canonical form (entries sorted by key, fields in one order).
fn fmt(root: &Path) -> Result<String, String> {
    let mut n = 0;
    for code in &shared::CODES[1..] {
        let c = read_catalog(root, code)?;
        let path = catalog_path(root, code);
        let want = catalog_text(&c);
        if std::fs::read_to_string(&path).unwrap_or_default() != want {
            std::fs::write(&path, want).map_err(|e| format!("{}: {e}", path.display()))?;
            n += 1;
        }
    }
    Ok(format!("{n} catalogs rewritten"))
}

fn carry(root: &Path, old: &str, new: &str) -> Result<String, String> {
    let ix = index(root)?;
    let new_k = u64::from_str_radix(new, 16).map_err(|_| format!("{new}: not a key"))?;
    let (m, _, _) = ix
        .msgs
        .get(&new_k)
        .ok_or_else(|| format!("{new} is not a message of the app"))?;
    let mut moved = 0;
    for code in &shared::CODES[1..] {
        let mut c = read_catalog(root, code)?;
        let Some(mut e) = c.msgs.remove(old) else {
            continue;
        };
        e.remove("src");
        e.remove("src_one");
        e.remove("src_other");
        match &m.src {
            Src::One(s) => {
                e.insert("src".into(), s.clone().into());
            }
            Src::Plural(a, b) => {
                e.insert("src_one".into(), a.clone().into());
                e.insert("src_other".into(), b.clone().into());
            }
        }
        e.insert("carried_from".into(), old.to_string().into());
        c.msgs.insert(new.to_string(), e);
        std::fs::write(catalog_path(root, code), catalog_text(&c)).map_err(|e| e.to_string())?;
        moved += 1;
    }
    Ok(format!(
        "carried {old} → {new} in {moved} catalogs (a {} message: say so in the PR)",
        m.kind
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_unescape() {
        assert_eq!(
            string_value(r#""a\u{201c}b\n""#).as_deref(),
            Some("a\u{201c}b\n")
        );
        assert_eq!(string_value(r##"r#"x "y""#"##).as_deref(), Some("x \"y\""));
        assert_eq!(
            string_value("\"one \\\n    two\"").as_deref(),
            Some("one two")
        );
        assert_eq!(string_value("42"), None);
        assert_eq!(string_value("'c'"), None);
    }

    #[test]
    fn what_follows_a_test_only_macro_item_is_read() {
        let s = scan(
            r#"
            #[cfg(test)]
            thread_local! { static A: &str = tr!("In a test"); }
            impl B { fn b() { tr!("Read") } }
            "#,
        )
        .expect("scan");
        let got: Vec<Src> = s.msgs.iter().map(|m| m.src.clone()).collect();
        assert_eq!(got, [Src::One("Read".into())]);
    }

    #[test]
    fn calls_are_read_with_kind_context_and_plurals() {
        let s = scan(
            r#"
            fn f() {
                let a = tr!("Close all");
                let b = tr!(safety, ctx = "menu", note = "n", "Close {host}?", host = h);
                let c = myxterm_l10n::trn!(safety, n = k, one = "{n} tab", other = "{n} tabs", x = y);
                let d = format!("{}", tr!(button, "Quit"));
            }
            #[cfg(test)]
            mod tests { fn t() { tr!("In a test"); } }
            "#,
        )
        .expect("scan");
        let got: Vec<(&str, &str, Src)> = s
            .msgs
            .iter()
            .map(|m| (m.kind, m.ctx.as_str(), m.src.clone()))
            .collect();
        assert_eq!(
            got,
            [
                ("plain", "", Src::One("Close all".into())),
                ("safety", "menu", Src::One("Close {host}?".into())),
                (
                    "safety",
                    "",
                    Src::Plural("{n} tab".into(), "{n} tabs".into())
                ),
                ("button", "", Src::One("Quit".into())),
            ]
        );
        assert_eq!(s.msgs[1].note, "n");
        assert_eq!(s.msgs[0].key(), shared::key("", "", "Close all"));
    }

    #[test]
    fn the_audit_finds_bare_text_and_skips_what_is_not_ui() {
        let s = scan(
            r#"
            fn f() {
                let a = "Close and disconnect";
                let b = "Cancel";
                let c = "set-ui-language";
                let d = "PROD";
                let e = x.expect("tables are built");
                let f = div().id("Some id here");
                let g = "A marked one"; // l10n: not-ui a protocol word
                // l10n: not-ui the next line too
                let h = "Another marked one";
                log::warn!("Something went wrong");
                assert_eq!(x, "Close it now");
                let i = tr!("Wrapped text");
                let j = "https://myxterm.org/docs";
                let k = "{host} \u{b7} {port}";
            }
            #[test]
            fn t() { let x = "In a test fn"; }
            #[cfg(test)]
            mod tests { const X: &str = "In tests"; }
            "#,
        )
        .expect("scan");
        let found: Vec<&str> = s.bare.iter().map(|f| f.what.as_str()).collect();
        assert_eq!(found, ["Close and disconnect", "Cancel"]);
        assert_eq!(s.bare[0].line, 3);
    }

    #[test]
    fn a_shared_string_copy_of_translated_text_is_found() {
        let s = scan(
            r#"
            fn f() {
                let a = gpui::SharedString::from(tr!("Settings"));
                let b = SharedString::new_static(tr!("Settings"));
                let c = SharedString::from(name);
            }
            "#,
        )
        .expect("scan");
        assert_eq!(s.copies.len(), 1);
        assert_eq!(s.copies[0].line, 3);
    }

    #[test]
    fn ui_text_heuristic() {
        for ui in [
            "Close tab",
            "Cancel",
            "Quit",
            "Close and disconnect",
            "Paste anyway?",
            "Open\u{2026}",
        ] {
            assert!(looks_like_ui(ui), "{ui}");
        }
        for not in [
            "PROD",
            "tab",
            "set-ui-scale",
            "MYXTERM_LANG",
            "",
            "{n}",
            "/usr/bin/ssh",
            "Ok",
            "a b",
        ] {
            assert!(!looks_like_ui(not), "{not}");
        }
    }

    #[test]
    fn catalog_entries_are_checked_like_the_build() {
        let k = shared::key_hex(shared::key("", "", "Close {host}?"));
        let mut m = toml::Table::new();
        m.insert("src".into(), "Close {host}?".into());
        m.insert("tgt".into(), "Закрыть {host}?".into());
        assert!(entry_problems("ru", &k, &m).is_empty());
        m.insert("tgt".into(), "Закрыть {хост}?".into());
        assert!(!entry_problems("ru", &k, &m).is_empty());
        assert!(!entry_problems("ru", "0000000000000000", &m).is_empty());
        // Plates stay English.
        let k = shared::key_hex(shared::key("", "", "Paste into PROD?"));
        let mut m = toml::Table::new();
        m.insert("src".into(), "Paste into PROD?".into());
        m.insert("tgt".into(), "Вставить в ПРОД?".into());
        assert_eq!(entry_problems("ru", &k, &m).len(), 1);
        // Plural forms: exactly the language's categories.
        let k = shared::key_hex(shared::key("", "{n} tab", "{n} tabs"));
        let mut m = toml::Table::new();
        m.insert("src_one".into(), "{n} tab".into());
        m.insert("src_other".into(), "{n} tabs".into());
        m.insert("tgt_one".into(), "{n} вкладка".into());
        m.insert("tgt_few".into(), "{n} вкладки".into());
        assert_eq!(entry_problems("ru", &k, &m), ["`tgt_many` is missing"]);
        m.insert("tgt_many".into(), "{n} вкладок".into());
        assert!(entry_problems("ru", &k, &m).is_empty());
        m.insert("tgt_other".into(), "{n} вкладки".into());
        assert_eq!(entry_problems("ru", &k, &m).len(), 1);
    }

    #[test]
    fn only_the_desktop_may_depend_on_the_translations() {
        let meta = serde_json::json!({ "packages": [
            { "name": "myxterm-desktop", "dependencies": [{ "name": "myxterm-l10n", "kind": null }] },
            { "name": "myxterm-sessions", "dependencies": [{ "name": "myxterm-l10n", "kind": null }] },
            { "name": "myxterm-helper", "dependencies": [{ "name": "myxterm-l10n", "kind": "dev" }] },
        ]});
        let bad = users(&meta);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].starts_with("myxterm-sessions"));
    }

    #[test]
    fn an_untrusted_change_may_not_mark_text_reviewed() {
        let cat = |reviewed: Option<&str>, tgt: &str, approved: &str| {
            parse_catalog(
                "ru",
                &format!(
                    "[language]\ncode = \"ru\"\noffered = false\napproved_by = \"{approved}\"\n[msg.00]\nsrc = \"a\"\ntgt = \
                     \"{tgt}\"\n{}",
                    reviewed.map(|r| format!("reviewed = \"{r}\"\n")).unwrap_or_default()
                ),
            )
            .expect("catalog")
        };
        assert!(review_changes(&cat(None, "x", ""), &cat(None, "y", "")).is_empty());
        assert_eq!(
            review_changes(&cat(None, "x", ""), &cat(Some("me"), "x", "")).len(),
            1
        );
        assert_eq!(
            review_changes(&cat(Some("me"), "x", ""), &cat(Some("me"), "y", "")).len(),
            1
        );
        assert!(review_changes(&cat(Some("me"), "x", ""), &cat(Some("me"), "x", "")).is_empty());
        assert_eq!(
            review_changes(&cat(None, "x", ""), &cat(None, "x", "someone")).len(),
            1
        );
    }
}
