//! Custom environment labels (discussion #86): a name, a colour and a "production-like" flag, kept in
//! `environments.toml` next to `sessions.toml`.
//!
//! - **PROD stays built in**: `prod` / `production` (and the built-in `staging` / `lab` words) can't be redefined.
//!   A custom label marked production-like gets every PROD guard, because [`crate::is_prod_env`] asks the installed
//!   labels ([`install`]); the app draws it with PROD's red so what is enforced and what is seen agree.
//! - **Validated**: names are 1–[`MAX_NAME`] characters (letters, digits, space, `-`, `_`, `.`), unique ignoring
//!   case and surrounding spaces; colours come from a fixed palette that has accessible values in every theme; at
//!   most [`MAX_LABELS`] labels. A file that fails any rule is refused whole, never half-loaded.
//! - **Import / export**: the same TOML; exporting and importing gives back the same labels.
//! - Writes are atomic (`myxterm_paths::store`), and a newer file's unknown fields are refused, not dropped.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, RwLock};

/// Most labels in the file.
pub const MAX_LABELS: usize = 32;
/// Longest name, in characters.
pub const MAX_NAME: usize = 24;
/// Largest file read (import or load).
const MAX_FILE: u64 = 64 * 1024;
/// File format version.
const VERSION: u32 = 1;

/// The colours a label can take. The app maps each to a theme role with dark, light and high-contrast values; red
/// is not offered (red means PROD only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EnvColour {
    Blue,
    Violet,
    Green,
    Orange,
    Slate,
}

impl EnvColour {
    pub const ALL: [EnvColour; 5] = [
        EnvColour::Blue,
        EnvColour::Violet,
        EnvColour::Green,
        EnvColour::Orange,
        EnvColour::Slate,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EnvColour::Blue => "Blue",
            EnvColour::Violet => "Violet",
            EnvColour::Green => "Green",
            EnvColour::Orange => "Orange",
            EnvColour::Slate => "Slate",
        }
    }
}

/// One custom label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvLabel {
    pub name: String,
    pub colour: EnvColour,
    /// Sessions with this label get the PROD guards (confirmations, paste guard, strip, close sheets).
    #[serde(default)]
    pub production_like: bool,
}

/// What can be wrong with a label or a labels file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelError {
    Empty,
    TooLong,
    BadCharacter(char),
    BuiltIn(String),
    Duplicate(String),
    TooMany,
    File(String),
    /// A lab-class mark on a name that may not carry one.
    NotLabClass(String),
}

impl std::fmt::Display for LabelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LabelError::Empty => write!(f, "a label needs a name"),
            LabelError::TooLong => write!(f, "a label name is at most {MAX_NAME} characters"),
            LabelError::BadCharacter(c) => write!(
                f,
                "\u{201c}{}\u{201d} can't be in a label name (letters, digits, spaces, - _ . only)",
                c.escape_default()
            ),
            LabelError::BuiltIn(n) => {
                write!(f, "\u{201c}{n}\u{201d} is built in and can't be redefined")
            }
            LabelError::Duplicate(n) => write!(f, "there is already a label \u{201c}{n}\u{201d}"),
            LabelError::TooMany => write!(f, "at most {MAX_LABELS} labels"),
            LabelError::NotLabClass(n) => write!(
                f,
                "\u{201c}{n}\u{201d} can't be lab-class (only lab, dev, test, or a label that isn't production-like)"
            ),
            LabelError::File(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for LabelError {}

/// Words with a built-in meaning: PROD (and its long form), staging and lab (see the app's environment styles).
const BUILT_IN: [&str; 8] = [
    "prod",
    "production",
    "staging",
    "stage",
    "stg",
    "lab",
    "dev",
    "test",
];

/// The comparison key of a name: trimmed, lower case.
fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Whether two names are the same label (trimmed, case ignored), without allocating: [`crate::is_prod_env`] runs
/// for every row drawn.
fn same(a: &str, b: &str) -> bool {
    a.trim()
        .chars()
        .flat_map(char::to_lowercase)
        .eq(b.trim().chars().flat_map(char::to_lowercase))
}

/// Whether `name` is a built-in environment word.
pub fn is_built_in(name: &str) -> bool {
    BUILT_IN.contains(&key(name).as_str())
}

/// Checks a name and returns it trimmed.
pub fn check_name(name: &str) -> Result<String, LabelError> {
    let n = name.trim();
    if n.is_empty() {
        return Err(LabelError::Empty);
    }
    if n.chars().count() > MAX_NAME {
        return Err(LabelError::TooLong);
    }
    if let Some(bad) = n
        .chars()
        .find(|c| !(c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')))
    {
        return Err(LabelError::BadCharacter(bad));
    }
    if is_built_in(n) {
        return Err(LabelError::BuiltIn(n.to_string()));
    }
    Ok(n.to_string())
}

/// A label named with one of production's other names ([`crate::PROD_ALIASES`]: `prd`, `live`) is PROD wherever it is
/// used ([`crate::is_prod_env`]), so it is production-like whatever was ticked. Such a name stays allowed rather than
/// built-in: a labels file saved before these words meant PROD still loads, whole (SESS-002).
fn prod_alias_is_production_like(label: &mut EnvLabel) {
    if crate::is_prod_alias(&label.name) {
        label.production_like = true;
    }
}

/// The custom labels, in the user's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvLabels {
    labels: Vec<EnvLabel>,
    /// Labels the user marked lab-class for AI agents (MCP-001, design 7.4), in the user's order, trimmed. Only
    /// [`LAB_CLASS_WORDS`] and defined custom labels that are not production-like; see [`EnvLabels::set_lab_class`].
    lab_class: Vec<String>,
}

/// Built-in words that may be marked lab-class (review R2-M2): never a staging word, never a PROD word.
pub const LAB_CLASS_WORDS: [&str; 3] = ["lab", "dev", "test"];

/// The built-in words that are not production (the STG-or-LAB words of [`crate::agent_class`]).
pub const NON_PROD_WORDS: [&str; 6] = ["staging", "stage", "stg", "lab", "dev", "test"];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "label")]
    labels: Vec<EnvLabel>,
    /// Written only when not empty, so files without marks stay readable by earlier versions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lab_class: Vec<String>,
}

/// How many of the saved sessions `now` would lose the PROD guards if `next` with its `labels` (`None`: the present ones)
/// took their place. A session that isn't in `next` is not counted.
pub fn guards_lost(
    now: &[crate::Entry],
    next: &[crate::Entry],
    labels: Option<&EnvLabels>,
) -> usize {
    let prod: std::collections::HashSet<&str> = now
        .iter()
        .filter(|e| e.is_prod())
        .map(|e| e.id.as_str())
        .collect();
    next.iter()
        .filter(|e| {
            prod.contains(e.id.as_str())
                && !e.environment.as_deref().is_some_and(|env| match labels {
                    Some(l) => crate::is_prod_alias(env) || l.is_production_like(env),
                    None => crate::is_prod_env(env),
                })
        })
        .count()
}

impl EnvLabels {
    /// Validates every label (names trimmed); refused whole on the first problem.
    pub fn new(labels: Vec<EnvLabel>) -> Result<EnvLabels, LabelError> {
        let mut out = EnvLabels::default();
        for l in labels {
            out.add(l)?;
        }
        Ok(out)
    }

    pub fn labels(&self) -> &[EnvLabel] {
        &self.labels
    }

    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
    }

    /// The label called `name` (case and surrounding spaces ignored).
    pub fn get(&self, name: &str) -> Option<&EnvLabel> {
        self.labels.iter().find(|l| same(&l.name, name))
    }

    /// Whether `name` is a custom label marked production-like.
    pub fn is_production_like(&self, name: &str) -> bool {
        self.get(name).is_some_and(|l| l.production_like)
    }

    /// Whether `name` (a custom label or a built-in word) is marked lab-class for AI agents.
    pub fn is_lab_class(&self, name: &str) -> bool {
        self.lab_class.iter().any(|m| same(m, name))
    }

    /// The lab-class marks, in the user's order.
    pub fn lab_class(&self) -> &[String] {
        &self.lab_class
    }

    /// Whether `name` may carry a lab-class mark: `lab`, `dev`, `test`, or a defined custom label that is not
    /// production-like (review R2-M2). Staging words, PROD words and undefined names never may.
    pub fn may_be_lab_class(&self, name: &str) -> bool {
        let n = name.trim();
        if LAB_CLASS_WORDS.iter().any(|w| same(w, n)) {
            return true;
        }
        self.get(n)
            .is_some_and(|l| !l.production_like && !crate::is_prod_alias(&l.name))
    }

    /// Marks or unmarks `name` as lab-class. Marking a name that may not carry the mark is an error.
    pub fn set_lab_class(&mut self, name: &str, on: bool) -> Result<(), LabelError> {
        let n = name.trim();
        if !on {
            self.lab_class.retain(|m| !same(m, n));
            return Ok(());
        }
        if !self.may_be_lab_class(n) {
            return Err(LabelError::NotLabClass(n.to_string()));
        }
        if !self.is_lab_class(n) {
            let canonical = self.get(n).map_or_else(|| key(n), |l| l.name.clone());
            self.lab_class.push(canonical);
        }
        Ok(())
    }

    /// Keeps the marks consistent with the labels after an edit: a removed or now production-like label loses its
    /// mark (stricter, never looser).
    fn prune_lab_class(&mut self) {
        let keep: Vec<String> = self
            .lab_class
            .iter()
            .filter(|m| self.may_be_lab_class(m))
            .cloned()
            .collect();
        self.lab_class = keep;
    }

    /// Adds a label at the end.
    pub fn add(&mut self, mut label: EnvLabel) -> Result<(), LabelError> {
        label.name = check_name(&label.name)?;
        prod_alias_is_production_like(&mut label);
        if let Some(l) = self.get(&label.name) {
            return Err(LabelError::Duplicate(l.name.clone()));
        }
        if self.labels.len() >= MAX_LABELS {
            return Err(LabelError::TooMany);
        }
        self.labels.push(label);
        Ok(())
    }

    /// Replaces the label called `name` (its name may change, to one not taken by another label).
    pub fn update(&mut self, name: &str, mut label: EnvLabel) -> Result<(), LabelError> {
        label.name = check_name(&label.name)?;
        prod_alias_is_production_like(&mut label);
        let k = key(name);
        let Some(i) = self.labels.iter().position(|l| key(&l.name) == k) else {
            return Err(LabelError::File(format!(
                "no label \u{201c}{}\u{201d}",
                name.trim()
            )));
        };
        if let Some(other) = self
            .labels
            .iter()
            .enumerate()
            .find(|(j, l)| *j != i && key(&l.name) == key(&label.name))
        {
            return Err(LabelError::Duplicate(other.1.name.clone()));
        }
        let old = std::mem::replace(&mut self.labels[i], label);
        // A renamed label keeps its lab-class mark; one that became production-like loses it.
        let new_name = self.labels[i].name.clone();
        for m in &mut self.lab_class {
            if same(m, &old.name) {
                *m = new_name.clone();
            }
        }
        self.prune_lab_class();
        Ok(())
    }

    /// Removes the label called `name`; whether there was one.
    pub fn remove(&mut self, name: &str) -> bool {
        let k = key(name);
        let before = self.labels.len();
        self.labels.retain(|l| key(&l.name) != k);
        self.prune_lab_class();
        self.labels.len() != before
    }

    /// Imported labels: a label of the same name is replaced in place, a new one is added at the end. All or
    /// nothing: on any error nothing changes. Returns (added, replaced). Lab-class marks are never imported: a mark
    /// loosens what AI agents may do, so only a click in the running app sets one (MCP-001, design 2.1).
    pub fn merge(&mut self, other: &EnvLabels) -> Result<(usize, usize), LabelError> {
        let mut next = self.clone();
        let (mut added, mut replaced) = (0, 0);
        for l in &other.labels {
            if next.get(&l.name).is_some() {
                let name = l.name.clone();
                next.update(&name, l.clone())?;
                replaced += 1;
            } else {
                next.add(l.clone())?;
                added += 1;
            }
        }
        *self = next;
        Ok((added, replaced))
    }

    /// The labels as TOML (the file, and an export).
    pub fn to_toml(&self) -> String {
        let file = File {
            version: VERSION,
            labels: self.labels.clone(),
            lab_class: self.lab_class.clone(),
        };
        let body = toml::to_string_pretty(&file).unwrap_or_default();
        format!("# MyXterm environment labels\n{body}")
    }

    /// Reads labels from TOML (the file, or an import), validated whole.
    pub fn from_toml(text: &str) -> Result<EnvLabels, LabelError> {
        let file: File = toml::from_str(text).map_err(|e| {
            LabelError::File(format!(
                "not a MyXterm labels file: {}",
                e.message().lines().next().unwrap_or("unreadable")
            ))
        })?;
        if file.version != VERSION {
            return Err(LabelError::File(format!(
                "labels file version {} (this MyXterm reads version {VERSION})",
                file.version
            )));
        }
        if file.labels.len() > MAX_LABELS {
            return Err(LabelError::TooMany);
        }
        if file.lab_class.len() > MAX_LABELS + LAB_CLASS_WORDS.len() {
            return Err(LabelError::TooMany);
        }
        let mut out = EnvLabels::new(file.labels)?;
        // Every mark must name something that may carry one; anything else refuses the file whole (review R2-M2).
        for m in &file.lab_class {
            out.set_lab_class(m, true)?;
        }
        Ok(out)
    }

    /// Loads `path`; a missing file is no labels. A file that is too large or invalid is an error (and the caller
    /// keeps whatever it had: nothing is half-loaded).
    pub fn load(path: &Path) -> Result<EnvLabels, LabelError> {
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(EnvLabels::default());
            }
            Err(e) => return Err(LabelError::File(format!("can't read labels: {e}"))),
        };
        if meta.len() > MAX_FILE {
            return Err(LabelError::File(format!(
                "the labels file is larger than {} KB",
                MAX_FILE / 1024
            )));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| LabelError::File(format!("can't read labels: {e}")))?;
        EnvLabels::from_toml(&text)
    }

    /// Writes the labels to `path` atomically (the previous file kept as `.bak`).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        myxterm_paths::store::write_atomic(path, self.to_toml().as_bytes(), true)
    }
}

/// The labels file in the data directory.
pub fn path() -> Option<std::path::PathBuf> {
    crate::data_dir().map(|d| d.join("environments.toml"))
}

fn installed_cell() -> &'static RwLock<Arc<EnvLabels>> {
    static CELL: std::sync::OnceLock<RwLock<Arc<EnvLabels>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| RwLock::new(Arc::new(EnvLabels::default())))
}

/// Makes `labels` the ones every PROD test and every drawing uses (at start-up and after each change). Ends the
/// fail-closed state.
pub fn install(labels: EnvLabels) {
    let mut g = installed_cell().write().unwrap_or_else(|p| p.into_inner());
    *g = Arc::new(labels);
    FAIL_CLOSED.store(false, std::sync::atomic::Ordering::Relaxed);
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Changes every time labels are installed (fail-closed included): a view that derives something from the labels
/// (a terminal pane's background tint, issue #330) compares it each frame, one load, and derives again only after a
/// change.
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

static FAIL_CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The labels file couldn't be read: until labels are installed again, every tag that isn't a built-in word is
/// treated as production-like, so a production-like label never silently loses its PROD guards (fail closed).
pub fn install_fail_closed() {
    install(EnvLabels::default());
    FAIL_CLOSED.store(true, std::sync::atomic::Ordering::Relaxed);
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the labels are in the fail-closed state ([`install_fail_closed`]).
pub fn failed_closed() -> bool {
    FAIL_CLOSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `name` is an installed production-like label (no allocation, no copy of the list).
pub fn installed_production_like(name: &str) -> bool {
    if failed_closed() {
        let n = name.trim();
        return !n.is_empty() && !BUILT_IN.iter().any(|b| same(b, n));
    }
    let g = installed_cell().read().unwrap_or_else(|p| p.into_inner());
    !g.labels.is_empty() && g.is_production_like(name)
}

/// The installed labels.
pub fn installed() -> Arc<EnvLabels> {
    installed_cell()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// Serializes the tests that change or depend on the process-wide labels (tests run in parallel).
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str, colour: EnvColour, production_like: bool) -> EnvLabel {
        EnvLabel {
            name: name.into(),
            colour,
            production_like,
        }
    }

    #[test]
    fn names_are_checked_and_prod_stays_built_in() {
        assert_eq!(check_name("  QA  ").unwrap(), "QA");
        assert_eq!(check_name("Acme DR-2.east_1").unwrap(), "Acme DR-2.east_1");
        assert_eq!(check_name("Zürich").unwrap(), "Zürich");
        assert_eq!(check_name("   "), Err(LabelError::Empty));
        assert_eq!(
            check_name(&"x".repeat(MAX_NAME + 1)),
            Err(LabelError::TooLong)
        );
        assert!(check_name(&"x".repeat(MAX_NAME)).is_ok());
        for bad in ["a/b", "a\nb", "a\u{202e}b", "a\"b", "a=b", "[x]"] {
            assert!(
                matches!(check_name(bad), Err(LabelError::BadCharacter(_))),
                "{bad:?}"
            );
        }
        for b in [
            "prod",
            "PROD",
            " Production ",
            "staging",
            "STG",
            "lab",
            "dev",
            "Test",
        ] {
            assert!(matches!(check_name(b), Err(LabelError::BuiltIn(_))), "{b}");
        }
    }

    /// SESS-002: "prd" and "live" mean PROD everywhere now. A label of that name (saved before, or made now) still
    /// loads, and is production-like whatever its file says, so its plate and its guards agree.
    #[test]
    fn a_label_named_like_production_loads_and_is_production_like() {
        let text = EnvLabels::new(vec![label("QA", EnvColour::Blue, false)])
            .unwrap()
            .to_toml()
            .replace("QA", "Live");
        assert!(text.contains("production_like = false"), "{text}");
        let l = EnvLabels::from_toml(&text).expect("the file still loads");
        assert!(l.is_production_like("live"));
        let mut l = EnvLabels::default();
        l.add(label("PRD", EnvColour::Slate, false)).unwrap();
        assert!(l.is_production_like("prd"));
        l.update("prd", label("Live", EnvColour::Green, false))
            .unwrap();
        assert!(l.is_production_like("LIVE"));
        l.update("live", label("QA", EnvColour::Green, false))
            .unwrap();
        assert!(!l.is_production_like("qa"));
    }

    #[test]
    fn labels_are_unique_bounded_and_refused_whole() {
        let mut l = EnvLabels::default();
        l.add(label("QA", EnvColour::Blue, false)).unwrap();
        assert_eq!(
            l.add(label(" qa ", EnvColour::Green, true)),
            Err(LabelError::Duplicate("QA".into()))
        );
        assert!(
            EnvLabels::new(vec![
                label("DR", EnvColour::Orange, true),
                label("dr", EnvColour::Slate, false),
            ])
            .is_err()
        );
        for i in 1..MAX_LABELS {
            l.add(label(&format!("L{i}"), EnvColour::Slate, false))
                .unwrap();
        }
        assert_eq!(
            l.add(label("one more", EnvColour::Slate, false)),
            Err(LabelError::TooMany)
        );
        // Update: rename to a free name works, to a taken one doesn't.
        l.update("qa", label("QA-2", EnvColour::Violet, true))
            .unwrap();
        assert!(l.is_production_like("qa-2"));
        assert_eq!(
            l.update("QA-2", label("L1", EnvColour::Violet, true)),
            Err(LabelError::Duplicate("L1".into()))
        );
        assert!(l.remove(" QA-2"));
        assert!(!l.remove("QA-2"));
    }

    #[test]
    fn export_and_import_round_trip() {
        let l = EnvLabels::new(vec![
            label("QA", EnvColour::Blue, false),
            label("Acme DR", EnvColour::Orange, true),
            label("Zürich", EnvColour::Violet, false),
        ])
        .unwrap();
        let text = l.to_toml();
        assert_eq!(EnvLabels::from_toml(&text).unwrap(), l);
        // Through a file, atomically.
        let dir = std::env::temp_dir().join(format!("myxterm-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("environments.toml");
        assert_eq!(
            EnvLabels::load(&p).unwrap(),
            EnvLabels::default(),
            "missing = none"
        );
        l.save(&p).unwrap();
        assert_eq!(EnvLabels::load(&p).unwrap(), l);
        // Merge: the same name is replaced in place, a new one appended.
        let mut mine = EnvLabels::new(vec![label("qa", EnvColour::Green, true)]).unwrap();
        assert_eq!(mine.merge(&l).unwrap(), (2, 1));
        assert_eq!(mine, l);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_files_are_refused_whole_with_a_reason() {
        let cases = [
            ("version = 2\n", "version 2"),
            ("nonsense", "not a MyXterm labels file"),
            (
                "version = 1\n[[label]]\nname = \"QA\"\ncolour = \"red\"\n",
                "not a MyXterm labels file",
            ),
            (
                "version = 1\n[[label]]\nname = \"QA\"\ncolour = \"blue\"\nextra = 1\n",
                "not a MyXterm labels file",
            ),
            (
                "version = 1\n[[label]]\nname = \"prod\"\ncolour = \"blue\"\n",
                "built in",
            ),
            (
                "version = 1\n[[label]]\nname = \"QA\"\ncolour = \"blue\"\n[[label]]\nname = \"qa\"\ncolour = \"slate\"\n",
                "already a label",
            ),
        ];
        for (text, why) in cases {
            let e = EnvLabels::from_toml(text).unwrap_err().to_string();
            assert!(e.contains(why), "{text:?}: {e}");
        }
        let mut many = String::from("version = 1\n");
        for i in 0..=MAX_LABELS {
            many.push_str(&format!("[[label]]\nname = \"L{i}\"\ncolour = \"blue\"\n"));
        }
        assert_eq!(EnvLabels::from_toml(&many), Err(LabelError::TooMany));
        // An empty file of the right version is no labels.
        assert!(EnvLabels::from_toml("version = 1\n").unwrap().is_empty());
    }

    /// A production-like custom label gets every PROD guard: the one PROD test says so, and only while installed.
    #[test]
    fn a_production_like_label_is_prod_for_every_guard() {
        let _g = test_lock();
        // A name no other test installs (the registry is process-wide).
        let name = "Guard Test PRD";
        assert!(!crate::is_prod_env(name));
        let mut l = EnvLabels::new(vec![label(name, EnvColour::Orange, true)]).unwrap();
        l.add(label("Guard Test QA", EnvColour::Blue, false))
            .unwrap();
        install(l.clone());
        assert!(crate::is_prod_env(name));
        assert!(crate::is_prod_env(" guard test prd "));
        assert!(!crate::is_prod_env("Guard Test QA"));
        assert!(crate::is_prod_env("PROD"), "PROD stays built in");
        l.update(name, label(name, EnvColour::Orange, false))
            .unwrap();
        install(l);
        assert!(!crate::is_prod_env(name));
        // A labels file that can't be read: every custom tag is PROD until labels are installed again; built-in
        // words keep their meaning.
        install_fail_closed();
        assert!(crate::is_prod_env(name));
        assert!(crate::is_prod_env("anything"));
        assert!(
            !crate::is_prod_env("staging")
                && !crate::is_prod_env(" LAB ")
                && !crate::is_prod_env("")
        );
        install(EnvLabels::default());
        assert!(!crate::is_prod_env("anything"));
    }

    /// Issue #330: every install (fail-closed included) changes the generation views compare.
    #[test]
    fn every_install_changes_the_generation() {
        let _g = test_lock();
        let g0 = generation();
        install(EnvLabels::default());
        let g1 = generation();
        assert_ne!(g0, g1);
        install_fail_closed();
        assert_ne!(generation(), g1);
        install(EnvLabels::default());
    }
}
