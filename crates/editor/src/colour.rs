//! Colours for the languages that administrators edit most: which bytes of a line are a comment, a text, a number, a
//! word of the language, a name or a mark. By rules of our own, line by line, so that a key in a file of 500 000 lines
//! costs as much as in a short one. It is a help for the eye and no parser: a wrong colour changes nothing.

use std::ops::Range;
use std::sync::Arc;

/// What a piece of a line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Comment,
    Text,
    Number,
    /// A word of the language.
    Word,
    /// A key, a variable, an attribute.
    Name,
    /// A section, a heading, a tag.
    Mark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub at: Range<usize>,
    pub ink: Ink,
}

/// What a line starts in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum State {
    #[default]
    Plain,
    /// In a comment, so many deep.
    Comment(u8),
    /// In the quote of this number.
    Quote(u8),
    /// In a here document that ends with this line.
    Here(Arc<Here>),
    Tag,
}

#[derive(Debug, PartialEq, Eq)]
struct Here {
    end: String,
    /// `<<-`: tabs may stand before the end.
    tabs: bool,
}

struct Quote {
    open: &'static str,
    close: &'static str,
    /// A backslash takes the next character with it.
    escapes: bool,
    /// Goes on over the end of a line.
    lines: bool,
    /// One character only (`'a'` in C and Rust, where a single `'` is something else).
    one: bool,
}

const fn quote(open: &'static str, close: &'static str, escapes: bool, lines: bool) -> Quote {
    Quote {
        open,
        close,
        escapes,
        lines,
        one: false,
    }
}

const DOUBLE: Quote = quote("\"", "\"", true, false);
const SINGLE: Quote = quote("'", "'", true, false);
const RAW_SINGLE: Quote = quote("'", "'", false, false);
const LETTER: Quote = Quote {
    one: true,
    ..quote("'", "'", true, false)
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Keys {
    None,
    /// What stands before this on a line is a key.
    Before(u8),
    /// The first word of a line is one (nginx, sshd_config, a switch).
    First,
}

struct Rules {
    /// These start a comment to the end of the line.
    line: &'static [&'static str],
    /// Only after a space or at the start of the line.
    line_apart: bool,
    /// Only as the first thing on a line.
    line_first: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    nested: bool,
    /// The longer ones first.
    quotes: &'static [Quote],
    /// Sorted.
    words: &'static [&'static str],
    /// Upper and lower case are the same.
    fold: bool,
    /// `$name`, `${name}`.
    variables: bool,
    keys: Keys,
    /// `[section]`
    sections: bool,
    here: bool,
}

const NOTHING: Rules = Rules {
    line: &[],
    line_apart: false,
    line_first: &[],
    block: None,
    nested: false,
    quotes: &[],
    words: &[],
    fold: false,
    variables: false,
    keys: Keys::None,
    sections: false,
    here: false,
};

static SHELL: Rules = Rules {
    line: &["#"],
    line_apart: true,
    quotes: &[
        quote("$'", "'", true, true),
        quote("'", "'", false, true),
        quote("\"", "\"", true, true),
    ],
    words: &[
        "alias", "break", "case", "continue", "declare", "do", "done", "echo", "elif", "else",
        "esac", "eval", "exec", "exit", "export", "false", "fi", "for", "function", "if", "in",
        "local", "printf", "read", "readonly", "return", "select", "set", "shift", "source",
        "then", "trap", "true", "typeset", "unset", "until", "while",
    ],
    variables: true,
    here: true,
    ..NOTHING
};

static CONF: Rules = Rules {
    line: &["#"],
    line_apart: true,
    line_first: &[";", "!"],
    quotes: &[DOUBLE, RAW_SINGLE],
    words: &["false", "no", "none", "off", "on", "true", "yes"],
    fold: true,
    keys: Keys::Before(b'='),
    sections: true,
    ..NOTHING
};

/// `name value …`: nginx, Apache, sshd, switches and routers.
static DIRECTIVES: Rules = Rules {
    variables: true,
    keys: Keys::First,
    ..CONF
};

static TOML: Rules = Rules {
    line: &["#"],
    quotes: &[
        quote("\"\"\"", "\"\"\"", true, true),
        quote("'''", "'''", false, true),
        DOUBLE,
        RAW_SINGLE,
    ],
    words: &["false", "true"],
    keys: Keys::Before(b'='),
    sections: true,
    ..NOTHING
};

static YAML: Rules = Rules {
    line: &["#"],
    line_apart: true,
    quotes: &[DOUBLE, RAW_SINGLE],
    words: &["false", "no", "null", "off", "on", "true", "yes"],
    fold: true,
    keys: Keys::Before(b':'),
    ..NOTHING
};

static JSON: Rules = Rules {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[DOUBLE],
    words: &["false", "null", "true"],
    ..NOTHING
};

static PYTHON: Rules = Rules {
    line: &["#"],
    quotes: &[
        quote("\"\"\"", "\"\"\"", true, true),
        quote("'''", "'''", true, true),
        DOUBLE,
        SINGLE,
    ],
    words: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield",
    ],
    ..NOTHING
};

static RUBY: Rules = Rules {
    line: &["#"],
    quotes: &[DOUBLE, SINGLE],
    words: &[
        "begin", "break", "case", "class", "def", "do", "else", "elsif", "end", "ensure", "false",
        "for", "if", "in", "module", "next", "nil", "not", "or", "require", "rescue", "return",
        "self", "super", "then", "true", "unless", "until", "when", "while", "yield",
    ],
    ..NOTHING
};

static PERL: Rules = Rules {
    line: &["#"],
    line_apart: true,
    quotes: &[DOUBLE, SINGLE],
    words: &[
        "die", "else", "elsif", "for", "foreach", "if", "last", "local", "my", "next", "our",
        "package", "print", "return", "sub", "unless", "until", "use", "while",
    ],
    variables: true,
    ..NOTHING
};

static LUA: Rules = Rules {
    line: &["--"],
    block: Some(("--[[", "]]")),
    quotes: &[quote("[[", "]]", false, true), DOUBLE, SINGLE],
    words: &[
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if",
        "in", "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
    ],
    ..NOTHING
};

static SQL: Rules = Rules {
    line: &["--"],
    block: Some(("/*", "*/")),
    quotes: &[
        quote("'", "'", false, true),
        quote("\"", "\"", false, false),
    ],
    words: &[
        "add",
        "all",
        "alter",
        "and",
        "as",
        "asc",
        "begin",
        "between",
        "by",
        "cascade",
        "case",
        "commit",
        "constraint",
        "create",
        "database",
        "default",
        "delete",
        "desc",
        "distinct",
        "drop",
        "else",
        "end",
        "exists",
        "foreign",
        "from",
        "function",
        "grant",
        "group",
        "having",
        "in",
        "index",
        "inner",
        "insert",
        "into",
        "is",
        "join",
        "key",
        "left",
        "like",
        "limit",
        "not",
        "null",
        "on",
        "or",
        "order",
        "outer",
        "primary",
        "references",
        "returning",
        "revoke",
        "right",
        "rollback",
        "select",
        "set",
        "table",
        "then",
        "to",
        "trigger",
        "union",
        "unique",
        "update",
        "values",
        "view",
        "when",
        "where",
        "with",
    ],
    fold: true,
    ..NOTHING
};

static C: Rules = Rules {
    line: &["//"],
    line_first: &["#"],
    block: Some(("/*", "*/")),
    quotes: &[DOUBLE, LETTER],
    words: &[
        "auto",
        "bool",
        "break",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "constexpr",
        "continue",
        "default",
        "delete",
        "do",
        "double",
        "else",
        "enum",
        "extern",
        "false",
        "float",
        "for",
        "goto",
        "if",
        "inline",
        "int",
        "long",
        "namespace",
        "new",
        "nullptr",
        "private",
        "protected",
        "public",
        "return",
        "short",
        "signed",
        "sizeof",
        "static",
        "struct",
        "switch",
        "template",
        "this",
        "throw",
        "true",
        "try",
        "typedef",
        "typename",
        "union",
        "unsigned",
        "using",
        "virtual",
        "void",
        "volatile",
        "while",
    ],
    ..NOTHING
};

static RUST: Rules = Rules {
    line: &["//"],
    block: Some(("/*", "*/")),
    nested: true,
    quotes: &[
        quote("r#\"", "\"#", false, true),
        quote("\"", "\"", true, true),
        LETTER,
    ],
    words: &[
        "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
        "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super", "trait",
        "true", "type", "unsafe", "use", "where", "while",
    ],
    ..NOTHING
};

static GO: Rules = Rules {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[quote("`", "`", false, true), DOUBLE, LETTER],
    words: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "false",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "nil",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "true",
        "type",
        "var",
    ],
    ..NOTHING
};

/// JavaScript, TypeScript, Java, C#, Kotlin.
static SCRIPT: Rules = Rules {
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: &[quote("`", "`", true, true), DOUBLE, SINGLE],
    words: &[
        "abstract",
        "as",
        "async",
        "await",
        "boolean",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "default",
        "delete",
        "do",
        "double",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "final",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "int",
        "interface",
        "let",
        "long",
        "new",
        "null",
        "of",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "string",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "using",
        "var",
        "void",
        "while",
        "yield",
    ],
    ..NOTHING
};

static PHP: Rules = Rules {
    line: &["//", "#"],
    block: Some(("/*", "*/")),
    quotes: &[quote("\"", "\"", true, true), quote("'", "'", true, true)],
    words: &[
        "abstract",
        "and",
        "array",
        "as",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "declare",
        "default",
        "do",
        "echo",
        "else",
        "elseif",
        "extends",
        "false",
        "final",
        "finally",
        "fn",
        "for",
        "foreach",
        "function",
        "global",
        "if",
        "implements",
        "include",
        "interface",
        "isset",
        "match",
        "namespace",
        "new",
        "null",
        "or",
        "private",
        "protected",
        "public",
        "require",
        "require_once",
        "return",
        "static",
        "switch",
        "throw",
        "trait",
        "true",
        "try",
        "use",
        "var",
        "while",
    ],
    fold: true,
    variables: true,
    ..NOTHING
};

static CSS: Rules = Rules {
    block: Some(("/*", "*/")),
    quotes: &[DOUBLE, SINGLE],
    keys: Keys::Before(b':'),
    ..NOTHING
};

static POWERSHELL: Rules = Rules {
    line: &["#"],
    line_apart: true,
    block: Some(("<#", "#>")),
    quotes: &[
        quote("@\"", "\"@", false, true),
        quote("@'", "'@", false, true),
        quote("\"", "\"", false, true),
        quote("'", "'", false, true),
    ],
    words: &[
        "begin", "break", "catch", "class", "continue", "do", "else", "elseif", "end", "exit",
        "filter", "finally", "for", "foreach", "function", "if", "in", "param", "process",
        "return", "switch", "throw", "trap", "try", "until", "using", "while",
    ],
    fold: true,
    variables: true,
    ..NOTHING
};

static BATCH: Rules = Rules {
    line_first: &["::", "rem ", "@rem "],
    quotes: &[quote("\"", "\"", false, false)],
    words: &[
        "call",
        "cd",
        "copy",
        "del",
        "do",
        "echo",
        "else",
        "endlocal",
        "errorlevel",
        "exist",
        "exit",
        "for",
        "goto",
        "if",
        "in",
        "move",
        "not",
        "off",
        "on",
        "pause",
        "set",
        "setlocal",
        "shift",
        "start",
    ],
    fold: true,
    ..NOTHING
};

static MAKE: Rules = Rules {
    line: &["#"],
    quotes: &[DOUBLE, RAW_SINGLE],
    words: &[
        "define", "else", "endef", "endif", "export", "ifdef", "ifeq", "ifndef", "ifneq",
        "include", "override", "unexport",
    ],
    variables: true,
    keys: Keys::Before(b':'),
    ..NOTHING
};

static DOCKER: Rules = Rules {
    line_first: &["#"],
    quotes: &[DOUBLE, RAW_SINGLE],
    words: &[
        "add",
        "arg",
        "as",
        "cmd",
        "copy",
        "entrypoint",
        "env",
        "expose",
        "from",
        "healthcheck",
        "label",
        "onbuild",
        "run",
        "shell",
        "stopsignal",
        "user",
        "volume",
        "workdir",
    ],
    fold: true,
    variables: true,
    ..NOTHING
};

/// Terraform and other HCL.
static HCL: Rules = Rules {
    line: &["#", "//"],
    block: Some(("/*", "*/")),
    quotes: &[DOUBLE],
    words: &[
        "data",
        "false",
        "for",
        "for_each",
        "if",
        "in",
        "locals",
        "module",
        "null",
        "output",
        "provider",
        "resource",
        "terraform",
        "true",
        "variable",
    ],
    keys: Keys::Before(b'='),
    here: true,
    ..NOTHING
};

/// The language of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Shell,
    Conf,
    Directives,
    Toml,
    Yaml,
    Json,
    Python,
    Ruby,
    Perl,
    Lua,
    Sql,
    C,
    Rust,
    Go,
    Script,
    Php,
    Css,
    PowerShell,
    Batch,
    Make,
    Docker,
    Hcl,
    Xml,
    Markdown,
    Diff,
}

impl Language {
    /// By the name of the file, or else its first line. `None`: no colours.
    pub fn of(name: &str, first: &str) -> Option<Language> {
        use Language::*;
        let name = name.to_ascii_lowercase();
        // `nginx.conf.bak`, `app.yaml.orig`, `sudoers.rpmnew`: the file it is a copy of.
        let mut name = name.as_str();
        while let Some((rest, _)) = name.rsplit_once('.').filter(|(rest, end)| {
            !rest.is_empty()
                && matches!(
                    *end,
                    "bak"
                        | "old"
                        | "orig"
                        | "save"
                        | "rpmnew"
                        | "rpmsave"
                        | "dpkg-old"
                        | "dpkg-dist"
                )
        }) {
            name = rest;
        }
        let by_name = match name {
            "dockerfile" | "containerfile" => Some(Docker),
            "makefile" | "gnumakefile" => Some(Make),
            "vagrantfile" | "gemfile" | "rakefile" => Some(Ruby),
            ".bashrc" | ".bash_profile" | ".bash_aliases" | ".profile" | ".zshrc" | ".zprofile"
            | ".zshenv" | ".kshrc" | "profile" | "bashrc" | "crontab" | "pkgbuild" => Some(Shell),
            "sshd_config" | "ssh_config" | "nginx.conf" | "httpd.conf" | "apache2.conf"
            | "haproxy.cfg" | "sudoers" | "resolv.conf" | "ntp.conf" | "chrony.conf"
            | "dhcpd.conf" | "named.conf" | "squid.conf" | "rsyslog.conf" | ".htaccess"
            | "hosts" | "fstab" | "running-config" | "startup-config" => Some(Directives),
            ".env" | ".gitconfig" | ".npmrc" | ".editorconfig" => Some(Conf),
            _ => None,
        };
        if by_name.is_some() {
            return by_name;
        }
        let end = name.rsplit_once('.').map(|(_, e)| e);
        let by_end = match end.unwrap_or_default() {
            "sh" | "bash" | "zsh" | "ksh" | "fish" => Some(Shell),
            "conf" | "cfg" | "cnf" | "ini" | "properties" | "env" | "service" | "socket"
            | "timer" | "mount" | "target" | "desktop" | "repo" | "network" | "netdev" | "reg" => {
                Some(Conf)
            }
            "vhost" => Some(Directives),
            "toml" => Some(Toml),
            "yaml" | "yml" => Some(Yaml),
            "json" | "jsonc" | "json5" | "webmanifest" | "tfstate" => Some(Json),
            "py" | "pyw" | "pyi" => Some(Python),
            "rb" | "erb" => Some(Ruby),
            "pl" | "pm" => Some(Perl),
            "lua" => Some(Lua),
            "sql" => Some(Sql),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "ino" => Some(C),
            "rs" => Some(Rust),
            "go" => Some(Go),
            "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "java" | "cs" | "kt" | "kts"
            | "groovy" | "gradle" | "scala" => Some(Script),
            "php" | "phtml" => Some(Php),
            "css" | "scss" | "less" => Some(Css),
            "ps1" | "psm1" | "psd1" => Some(PowerShell),
            "bat" | "cmd" => Some(Batch),
            "mk" => Some(Make),
            "dockerfile" => Some(Docker),
            "tf" | "tfvars" | "hcl" => Some(Hcl),
            "xml" | "html" | "htm" | "xhtml" | "svg" | "plist" | "xsl" | "xsd" | "rdp"
            | "config" | "csproj" | "vue" => Some(Xml),
            "md" | "markdown" => Some(Markdown),
            "diff" | "patch" => Some(Diff),
            _ => None,
        };
        let by_end = match by_end {
            // The extension says it is a set-up file; whether as `a = b` or as `a b` its lines say.
            Some(Conf)
                if matches!(end, Some("conf" | "cfg")) && !first.trim_start().starts_with('[') =>
            {
                Some(Directives)
            }
            other => other,
        };
        by_end.or_else(|| by_first(first))
    }

    fn rules(self) -> &'static Rules {
        match self {
            Language::Shell => &SHELL,
            Language::Conf => &CONF,
            Language::Directives => &DIRECTIVES,
            Language::Toml => &TOML,
            Language::Yaml => &YAML,
            Language::Json => &JSON,
            Language::Python => &PYTHON,
            Language::Ruby => &RUBY,
            Language::Perl => &PERL,
            Language::Lua => &LUA,
            Language::Sql => &SQL,
            Language::C => &C,
            Language::Rust => &RUST,
            Language::Go => &GO,
            Language::Script => &SCRIPT,
            Language::Php => &PHP,
            Language::Css => &CSS,
            Language::PowerShell => &POWERSHELL,
            Language::Batch => &BATCH,
            Language::Make => &MAKE,
            Language::Docker => &DOCKER,
            Language::Hcl => &HCL,
            Language::Xml | Language::Markdown | Language::Diff => &NOTHING,
        }
    }
}

fn by_first(first: &str) -> Option<Language> {
    let first = first.trim_start();
    if let Some(run) = first.strip_prefix("#!") {
        let has = |what: &str| run.contains(what);
        return if has("python") {
            Some(Language::Python)
        } else if has("perl") {
            Some(Language::Perl)
        } else if has("ruby") {
            Some(Language::Ruby)
        } else if has("node") {
            Some(Language::Script)
        } else if has("php") {
            Some(Language::Php)
        } else if has("lua") {
            Some(Language::Lua)
        } else if has("sh") {
            Some(Language::Shell)
        } else {
            None
        };
    }
    if first.starts_with("<?php") {
        Some(Language::Php)
    } else if first.starts_with("<?xml") || first.starts_with("<!DOCTYPE") {
        Some(Language::Xml)
    } else {
        None
    }
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Goes through one line.
struct Line<'a> {
    text: &'a str,
    at: usize,
    out: Vec<Span>,
}

impl Line<'_> {
    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.text.as_bytes().get(at).copied()
    }

    /// Up to `to` it is `ink`.
    fn ink(&mut self, to: usize, ink: Ink) {
        let from = self.at;
        self.at = to;
        if from == to {
            return;
        }
        match self.out.last_mut() {
            Some(last) if last.ink == ink && last.at.end == from => last.at.end = to,
            _ => self.out.push(Span { at: from..to, ink }),
        }
    }

    fn ink_rest(&mut self, ink: Ink) {
        self.ink(self.text.len(), ink);
    }

    /// The end of the word that starts at `from`.
    fn word_end(&self, from: usize) -> usize {
        let more = self.text.as_bytes()[from..]
            .iter()
            .take_while(|b| is_word(**b));
        from + more.count()
    }

    /// Over one character that means nothing.
    fn step(&mut self) {
        self.at += self.rest().chars().next().map_or(1, char::len_utf8);
    }

    /// To the end of the comment that is `deep` deep, or of the line.
    fn comment(&mut self, rules: &Rules, mut deep: u8) -> State {
        let Some((open, close)) = rules.block else {
            return State::Plain;
        };
        let mut at = self.at;
        loop {
            let rest = &self.text[at..];
            let end = rest.find(close);
            let inner = rest
                .find(open)
                .filter(|i| rules.nested && end.is_none_or(|e| *i < e));
            if let Some(i) = inner {
                deep = deep.saturating_add(1);
                at += i + open.len();
            } else if let Some(e) = end {
                deep -= 1;
                at += e + close.len();
                if deep == 0 {
                    self.ink(at, Ink::Comment);
                    return State::Plain;
                }
            } else {
                self.ink_rest(Ink::Comment);
                return State::Comment(deep);
            }
        }
    }

    /// To the end of quote `n`, whose opening has been passed up to `from`.
    fn quoted(&mut self, rules: &Rules, n: usize, from: usize) -> State {
        let Some(q) = rules.quotes.get(n) else {
            return State::Plain;
        };
        let mut at = from;
        while at < self.text.len() {
            let rest = &self.text[at..];
            if q.escapes && rest.starts_with('\\') {
                at += 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            } else if rest.starts_with(q.close) {
                self.ink(at + q.close.len(), Ink::Text);
                return State::Plain;
            } else {
                at += rest.chars().next().map_or(1, char::len_utf8);
            }
        }
        self.ink_rest(Ink::Text);
        if q.lines {
            State::Quote(n as u8)
        } else {
            State::Plain
        }
    }

    /// `'a'`, `'\n'`; anything else that starts with a quote isn't one.
    fn letter(&self, close: &str) -> Option<usize> {
        let rest = self.rest();
        let mut chars = rest.char_indices().skip(1);
        let (_, first) = chars.next()?;
        if first == '\\' {
            let end = rest
                .char_indices()
                .skip(3)
                .take(10)
                .find(|(_, c)| close.starts_with(*c))?;
            return Some(self.at + end.0 + close.len());
        }
        let (at, _) = chars.next()?;
        rest[at..]
            .starts_with(close)
            .then_some(self.at + at + close.len())
    }

    fn number(&mut self) {
        let mut end = self.at;
        while let Some(b) = self.byte(end) {
            let point = b == b'.' && self.byte(end + 1).is_some_and(|n| n.is_ascii_digit());
            if !(is_word(b)
                || point
                || b == b':' && self.byte(end + 1).is_some_and(|n| n.is_ascii_hexdigit()))
            {
                break;
            }
            end += 1;
        }
        self.ink(end, Ink::Number);
    }

    fn variable(&mut self) {
        let from = self.at + 1;
        let end = match self.byte(from) {
            Some(b'{') => self.text[from..]
                .find('}')
                .map_or(self.text.len(), |i| from + i + 1),
            Some(b) if is_word(b) => self.word_end(from),
            Some(b'?' | b'!' | b'#' | b'@' | b'*' | b'$' | b'-') => from + 1,
            _ => from,
        };
        if end > from {
            self.ink(end, Ink::Name);
        } else {
            self.at = from;
        }
    }
}

/// `<<EOF`, `<<-'EOF'`; not `<<<` and not a shift.
fn here(rest: &str) -> Option<Here> {
    let r = rest.strip_prefix("<<")?;
    let (r, tabs) = match r.strip_prefix(['-', '~']) {
        Some(r) => (r, true),
        None => (r, false),
    };
    let r = r.trim_start_matches(' ');
    let (r, close) = match r.chars().next()? {
        q @ ('\'' | '"') => (&r[1..], Some(q)),
        '\\' => (&r[1..], None),
        _ => (r, None),
    };
    let end = match close {
        Some(q) => r.find(q)?,
        None => r.bytes().take_while(|b| is_word(*b)).count(),
    };
    let word = &r[..end];
    let name = word
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    (name && word.len() <= 64).then(|| Here {
        end: word.to_owned(),
        tabs,
    })
}

fn code(language: Language, text: &str, state: &State) -> (Vec<Span>, State) {
    let rules = language.rules();
    let mut l = Line {
        text,
        at: 0,
        out: Vec::new(),
    };
    let mut next = State::Plain;
    match state {
        State::Plain | State::Tag => {}
        State::Comment(deep) => next = l.comment(rules, (*deep).max(1)),
        State::Quote(n) => next = l.quoted(rules, usize::from(*n), 0),
        State::Here(h) => {
            let line = if h.tabs { text.trim_start() } else { text };
            if line == h.end {
                l.ink_rest(Ink::Mark);
                return (l.out, State::Plain);
            }
            l.ink_rest(Ink::Text);
            return (l.out, state.clone());
        }
    }
    if next != State::Plain {
        return (l.out, next);
    }
    if l.at == 0 {
        let start = text.len() - text.trim_start().len();
        let line = &text[start..];
        let begins = |p: &&str| {
            line.get(..p.len()).is_some_and(|l| {
                if rules.fold {
                    l.eq_ignore_ascii_case(p)
                } else {
                    l == *p
                }
            }) || line.len() + 1 == p.len() && p.trim_end().eq_ignore_ascii_case(line)
        };
        if rules.line_first.iter().any(begins) {
            let ink = if language == Language::C {
                Ink::Mark
            } else {
                Ink::Comment
            };
            l.at = start;
            l.ink_rest(ink);
            return (l.out, State::Plain);
        }
        if rules.sections && line.starts_with('[') {
            l.at = start;
            let end = line.rfind(']').map_or(text.len(), |i| start + i + 1);
            l.ink(end, Ink::Mark);
        }
        key(rules, &mut l, start);
    }
    let mut here_doc = None;
    while l.at < text.len() {
        let rest = l.rest();
        let before = l.at.checked_sub(1).and_then(|i| l.byte(i));
        let apart =
            before.is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b';' | b'(' | b'{'));
        if let Some((open, _)) = rules.block
            && rest.starts_with(open)
        {
            let from = l.at;
            l.ink(from + open.len(), Ink::Comment);
            match l.comment(rules, 1) {
                State::Plain => continue,
                other => return (l.out, other),
            }
        }
        if (apart || !rules.line_apart) && rules.line.iter().any(|c| rest.starts_with(c)) {
            l.ink_rest(Ink::Comment);
            break;
        }
        let quote = rules.quotes.iter().position(|q| rest.starts_with(q.open));
        if let Some(n) = quote {
            let q = &rules.quotes[n];
            if q.one {
                match l.letter(q.close) {
                    Some(end) => l.ink(end, Ink::Text),
                    None => l.step(),
                }
                continue;
            }
            let from = l.at;
            match l.quoted(rules, n, from + q.open.len()) {
                State::Plain => {}
                other => return (l.out, other),
            }
            // A name in JSON is a text before a colon.
            if language == Language::Json
                && l.rest().trim_start().starts_with(':')
                && let Some(last) = l.out.last_mut()
            {
                last.ink = Ink::Name;
            }
            continue;
        }
        let b = l.byte(l.at).unwrap_or_default();
        if b == b'\\' {
            l.step();
            if l.at < text.len() {
                l.step();
            }
            continue;
        }
        if rules.variables && b == b'$' {
            l.variable();
            continue;
        }
        if rules.here && here_doc.is_none() && rest.starts_with("<<") {
            here_doc = here(rest);
            let skip = rest.bytes().take_while(|b| *b == b'<').count();
            l.at += skip;
            continue;
        }
        let joined = before.is_some_and(|b| is_word(b) || b == b'-' || b == b'.' || b == b'/');
        if b.is_ascii_digit() && !before.is_some_and(is_word) {
            l.number();
            continue;
        }
        if is_word(b) {
            let end = l.word_end(l.at);
            let word = &text[l.at..end];
            let after = l.byte(end);
            let known = match rules.fold {
                true => rules
                    .words
                    .binary_search(&word.to_ascii_lowercase().as_str())
                    .is_ok(),
                false => rules.words.binary_search(&word).is_ok(),
            };
            if known && !joined && !matches!(after, Some(b'-' | b'/')) {
                l.ink(end, Ink::Word);
            } else {
                l.at = end;
            }
            continue;
        }
        l.step();
    }
    let next = here_doc.map_or(State::Plain, |h| State::Here(Arc::new(h)));
    (l.out, next)
}

/// The key at the start of a line.
fn key(rules: &Rules, l: &mut Line<'_>, start: usize) {
    let text = l.text;
    if l.at != 0 {
        return;
    }
    match rules.keys {
        Keys::None => {}
        Keys::First => {
            let end = start
                + text[start..]
                    .bytes()
                    .take_while(|b| is_word(*b) || *b == b'-')
                    .count();
            if end > start && matches!(l.byte(end), None | Some(b' ' | b'\t' | b';' | b'=')) {
                l.at = start;
                l.ink(end, Ink::Name);
            }
        }
        Keys::Before(sign) => {
            // `- name:` in a list, `export A=` in a file for the shell.
            let mut start = start;
            while text[start..].starts_with("- ") {
                start += 2;
                start += text[start..].len() - text[start..].trim_start().len();
            }
            let part = |b: u8| {
                is_word(b)
                    || matches!(
                        b,
                        b'-' | b'.'
                            | b'/'
                            | b'"'
                            | b'\''
                            | b'$'
                            | b'%'
                            | b'@'
                            | b'('
                            | b')'
                            | b' '
                            | b'*'
                    )
            };
            let end = start + text[start..].bytes().take_while(|b| part(*b)).count();
            let spaced = sign != b':' || matches!(l.byte(end + 1), None | Some(b' ' | b'\t'));
            let name = text[start..end].trim_end();
            if l.byte(end) == Some(sign) && spaced && !name.is_empty() {
                l.at = start;
                l.ink(start + name.len(), Ink::Name);
                l.at = end;
            }
        }
    }
}

fn xml(text: &str, state: &State) -> (Vec<Span>, State) {
    const RULES: Rules = Rules {
        block: Some(("<!--", "-->")),
        ..NOTHING
    };
    let mut l = Line {
        text,
        at: 0,
        out: Vec::new(),
    };
    let mut tag = false;
    match state {
        State::Comment(_) => match l.comment(&RULES, 1) {
            State::Plain => {}
            other => return (l.out, other),
        },
        State::Tag => tag = true,
        _ => {}
    }
    while l.at < text.len() {
        let rest = l.rest();
        if !tag {
            let Some(i) = rest.find('<') else { break };
            l.at += i;
            if l.rest().starts_with("<!--") {
                l.ink(l.at + 4, Ink::Comment);
                match l.comment(&RULES, 1) {
                    State::Plain => continue,
                    other => return (l.out, other),
                }
            }
            let name = l.rest()[1..]
                .bytes()
                .take_while(|b| is_word(*b) || matches!(b, b'/' | b'!' | b'?' | b'-' | b':' | b'.'))
                .count();
            if name == 0 {
                l.at += 1;
                continue;
            }
            l.ink(l.at + 1 + name, Ink::Mark);
            tag = true;
            continue;
        }
        let b = l.byte(l.at).unwrap_or_default();
        match b {
            b'>' => {
                l.ink(l.at + 1, Ink::Mark);
                tag = false;
            }
            b'"' | b'\'' => {
                let end = rest[1..].find(char::from(b));
                let end = end.map_or(text.len(), |i| l.at + i + 2);
                l.ink(end, Ink::Text);
            }
            b if is_word(b) => {
                let more = rest
                    .bytes()
                    .take_while(|b| is_word(*b) || matches!(b, b'-' | b':' | b'.'));
                l.ink(l.at + more.count(), Ink::Name);
            }
            _ => l.step(),
        }
    }
    (l.out, if tag { State::Tag } else { State::Plain })
}

fn markdown(text: &str, state: &State) -> (Vec<Span>, State) {
    let mut l = Line {
        text,
        at: 0,
        out: Vec::new(),
    };
    let fence = text.trim_start().starts_with("```") || text.trim_start().starts_with("~~~");
    let inside = matches!(state, State::Quote(_));
    if fence || inside {
        l.ink_rest(Ink::Text);
        let on = inside != fence;
        return (l.out, if on { State::Quote(0) } else { State::Plain });
    }
    if text.starts_with('#') {
        l.ink_rest(Ink::Mark);
    }
    if text.starts_with('>') {
        l.ink_rest(Ink::Comment);
    }
    while let Some(i) = l.rest().find('`') {
        let from = l.at + i;
        let Some(end) = text[from + 1..].find('`') else {
            break;
        };
        l.at = from;
        l.ink(from + end + 2, Ink::Text);
    }
    (l.out, State::Plain)
}

fn diff(text: &str) -> Vec<Span> {
    let mut l = Line {
        text,
        at: 0,
        out: Vec::new(),
    };
    if text.starts_with("@@") || text.starts_with("+++") || text.starts_with("---") {
        l.ink_rest(Ink::Mark);
    } else if text.starts_with('+') {
        l.ink_rest(Ink::Text);
    } else if text.starts_with('-') {
        l.ink_rest(Ink::Number);
    } else if !text.starts_with(' ') {
        l.ink_rest(Ink::Comment);
    }
    l.out
}

fn line(language: Language, text: &str, state: &State) -> (Vec<Span>, State) {
    match language {
        Language::Xml => xml(text, state),
        Language::Markdown => markdown(text, state),
        Language::Diff => (diff(text), State::Plain),
        other => code(other, text, state),
    }
}

/// Lines replaced by others: those from `from` up to `old` became those up to `new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changed {
    pub from: usize,
    pub old: usize,
    pub new: usize,
}

impl Changed {
    /// Both, one after the other, as one.
    pub fn then(self, next: Changed) -> Changed {
        // The part of `next` past what this one wrote is counted in the lines from before it.
        let past = next.old.saturating_sub(self.new);
        Changed {
            from: self.from.min(next.from),
            old: self.old + past,
            new: self.new.max(next.old) - next.old + next.new,
        }
    }
}

/// So many bytes behind a change are gone through at once: well under a millisecond.
const AT_ONCE: usize = 32 << 10;

/// The colours of a text.
#[derive(Debug, Clone)]
pub struct Colours {
    language: Language,
    /// What each line starts in, and what the last one ends in.
    starts: Vec<State>,
    /// So many of them are right; the others are from before a change.
    sure: usize,
    /// Those from here on follow from each other, up to `to`: once one is right, all are.
    from: usize,
    to: usize,
}

impl Colours {
    /// Goes through the whole text: off the window's thread.
    pub fn new<'a>(language: Language, lines: impl Iterator<Item = &'a str>) -> Colours {
        let mut starts = vec![State::Plain];
        for text in lines {
            let next = line(language, text, starts.last().unwrap_or(&State::Plain)).1;
            starts.push(next);
        }
        let n = starts.len();
        Colours {
            language,
            starts,
            sure: n,
            from: 0,
            to: n,
        }
    }

    pub fn language(&self) -> Language {
        self.language
    }

    /// After a change; `get` gives a line of the text as it is now. `false`: more lines may have other colours now, see
    /// [`Colours::go_on`].
    pub fn changed<'a>(&mut self, c: Changed, get: impl Fn(usize) -> &'a str) -> bool {
        self.changed_by(c, AT_ONCE, get)
    }

    fn changed_by<'a>(&mut self, c: Changed, bytes: usize, get: impl Fn(usize) -> &'a str) -> bool {
        let moved = |i: usize| i + c.new - c.old;
        if c.old < self.sure {
            (self.from, self.to) = (c.new, moved(self.sure));
        } else if c.old < self.to {
            (self.from, self.to) = (moved(self.from.max(c.old)), moved(self.to));
        } else if c.from < self.to {
            self.to = c.from + 1;
        }
        self.sure = self.sure.min(c.from + 1);
        let guess = self.starts[c.from].clone();
        let new = std::iter::repeat_n(guess, c.new - c.from - 1);
        self.starts.splice(c.from + 1..c.old, new);
        self.go_on(bytes, get)
    }

    /// Goes through so many more bytes. `true`: all is right again.
    pub fn go_on<'a>(&mut self, bytes: usize, get: impl Fn(usize) -> &'a str) -> bool {
        let mut done = 0;
        while self.sure < self.starts.len() {
            if done >= bytes {
                return false;
            }
            let i = self.sure;
            let text = get(i - 1);
            // An empty line is work, too.
            done += text.len() + 16;
            let next = line(self.language, text, &self.starts[i - 1]).1;
            if (self.from..self.to).contains(&i) && next == self.starts[i] {
                self.sure = self.to;
                continue;
            }
            self.starts[i] = next;
            self.sure += 1;
        }
        true
    }

    /// The pieces of line `i` that have a colour, in order. Until all is right again they may be those from before.
    pub fn of(&self, i: usize, text: &str) -> Vec<Span> {
        match self.starts.get(i) {
            Some(start) => line(self.language, text, start).0,
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ink::*;

    /// The pieces of every line, as text.
    fn inks(language: Language, text: &str) -> Vec<Vec<(String, Ink)>> {
        let lines: Vec<&str> = text.split('\n').collect();
        let c = Colours::new(language, lines.iter().copied());
        (0..lines.len())
            .map(|i| {
                (c.of(i, lines[i]).into_iter())
                    .map(|s| (lines[i][s.at].to_owned(), s.ink))
                    .collect()
            })
            .collect()
    }

    fn one(language: Language, text: &str) -> Vec<(String, Ink)> {
        inks(language, text).remove(0)
    }

    fn is(got: &[(String, Ink)], want: &[(&str, Ink)]) {
        let got: Vec<(&str, Ink)> = got.iter().map(|(t, i)| (t.as_str(), *i)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn the_words_of_every_language_are_sorted() {
        for r in [
            &SHELL,
            &CONF,
            &DIRECTIVES,
            &TOML,
            &YAML,
            &JSON,
            &PYTHON,
            &RUBY,
            &PERL,
            &LUA,
            &SQL,
            &C,
            &RUST,
            &GO,
            &SCRIPT,
            &PHP,
            &CSS,
            &POWERSHELL,
            &BATCH,
            &MAKE,
            &DOCKER,
            &HCL,
        ] {
            assert!(r.words.is_sorted(), "{:?}", r.words);
        }
    }

    #[test]
    fn a_language_is_known_by_name_or_first_line() {
        use Language as L;
        for (name, first, want) in [
            ("backup.SH", "", Some(L::Shell)),
            ("backup", "#!/usr/bin/env python3", Some(L::Python)),
            ("run", "#!/bin/bash -e", Some(L::Shell)),
            ("app.yaml.bak", "", Some(L::Yaml)),
            ("sshd_config", "", Some(L::Directives)),
            ("nginx.conf", "", Some(L::Directives)),
            ("pg.conf", "[main]", Some(L::Conf)),
            ("Dockerfile", "", Some(L::Docker)),
            ("notes.txt", "hello", None),
            (".bak", "", None),
            ("", "", None),
        ] {
            assert_eq!(L::of(name, first), want, "{name}");
        }
    }

    #[test]
    fn shell_quotes_go_over_lines_and_here_documents_end() {
        let got = inks(
            Language::Shell,
            "if [ -n \"$HOME\" ]; then # it's\ncat <<'EOF' | sort\ndon't $x\nEOF\necho 'a\nb' ${v}5 a#b",
        );
        is(
            &got[0],
            &[
                ("if", Word),
                ("\"$HOME\"", Text),
                ("then", Word),
                ("# it's", Comment),
            ],
        );
        is(&got[1], &[("'EOF'", Text)]);
        is(&got[2], &[("don't $x", Text)]);
        is(&got[3], &[("EOF", Mark)]);
        is(&got[4], &[("echo", Word), ("'a", Text)]);
        is(&got[5], &[("b'", Text), ("${v}", Name), ("5", Number)]);
        // Neither is a here document.
        let got = inks(Language::Shell, "x=$((1 << 2)); read y <<< \"a\"\nfi");
        is(&got[1], &[("fi", Word)]);
    }

    #[test]
    fn set_up_files() {
        is(
            &one(Language::Conf, "listen = 0.0.0.0:80 ; x"),
            &[("listen", Name), ("0.0.0.0:80", Number)],
        );
        is(&one(Language::Conf, "; note"), &[("; note", Comment)]);
        is(&one(Language::Conf, "[Unit]"), &[("[Unit]", Mark)]);
        is(
            &one(Language::Directives, "  PermitRootLogin no # x"),
            &[("PermitRootLogin", Name), ("no", Word), ("# x", Comment)],
        );
        is(
            &one(Language::Directives, "! switch"),
            &[("! switch", Comment)],
        );
        is(
            &one(Language::Yaml, "  - name: \"web\" # a"),
            &[("name", Name), ("\"web\"", Text), ("# a", Comment)],
        );
        is(&one(Language::Yaml, "url: http://a#b"), &[("url", Name)]);
        is(&one(Language::Yaml, "http://a:80/x"), &[("80", Number)]);
        is(
            &one(Language::Json, "{\"a\": [1.5, \"b\", null]}"),
            &[
                ("\"a\"", Name),
                ("1.5", Number),
                ("\"b\"", Text),
                ("null", Word),
            ],
        );
        is(
            &one(Language::Toml, "a.b = '''x"),
            &[("a.b", Name), ("'''x", Text)],
        );
        is(
            &one(Language::Docker, "FROM alpine AS x"),
            &[("FROM", Word), ("AS", Word)],
        );
    }

    #[test]
    fn code_in_c_and_rust() {
        is(
            &one(Language::C, "#include <x.h>"),
            &[("#include <x.h>", Mark)],
        );
        let got = inks(Language::C, "int a = '\\n'; /* x\ny */ return 0x1F; // z");
        is(
            &got[0],
            &[("int", Word), ("'\\n'", Text), ("/* x", Comment)],
        );
        is(
            &got[1],
            &[
                ("y */", Comment),
                ("return", Word),
                ("0x1F", Number),
                ("// z", Comment),
            ],
        );
        let got = inks(
            Language::Rust,
            "fn a<'x>(c: 'y') {} /* /* */\n*/ let s = \"a\\\"b\";",
        );
        is(
            &got[0],
            &[("fn", Word), ("'y'", Text), ("/* /* */", Comment)],
        );
        is(
            &got[1],
            &[("*/", Comment), ("let", Word), ("\"a\\\"b\"", Text)],
        );
        is(
            &one(Language::Sql, "SELECT 'it''s' FROM t1 -- x"),
            &[
                ("SELECT", Word),
                ("'it''s'", Text),
                ("FROM", Word),
                ("-- x", Comment),
            ],
        );
        is(
            &one(Language::Batch, "REM hello"),
            &[("REM hello", Comment)],
        );
        is(&one(Language::Batch, "remark"), &[]);
    }

    #[test]
    fn tags_headings_and_patches() {
        let got = inks(
            Language::Xml,
            "<a href='x'>b</a><!-- c\nd --><br\n id=\"1\">t",
        );
        is(
            &got[0],
            &[
                ("<a", Mark),
                ("href", Name),
                ("'x'", Text),
                (">", Mark),
                ("</a>", Mark),
                ("<!-- c", Comment),
            ],
        );
        is(&got[1], &[("d -->", Comment), ("<br", Mark)]);
        is(&got[2], &[("id", Name), ("\"1\"", Text), (">", Mark)]);
        let got = inks(Language::Markdown, "# A\n```\nx\n```\na `b` c");
        is(&got[0], &[("# A", Mark)]);
        is(&got[2], &[("x", Text)]);
        is(&got[4], &[("`b`", Text)]);
        is(&one(Language::Diff, "+a"), &[("+a", Text)]);
    }

    fn rng(seed: &mut u64) -> usize {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 33) as usize
    }

    const PIECES: [&str; 26] = [
        "'", "\"", "#", "/*", "*/", "<!--", "-->", "<<EOF", "EOF", "\\", "$", "${", "}", " ", "ж",
        "a", "9", "=", ":", "\"\"\"", "[", "]", "<", ">", "`", "r#\"",
    ];

    const ALL: [Language; 25] = {
        use Language::*;
        [
            Shell, Conf, Directives, Toml, Yaml, Json, Python, Ruby, Perl, Lua, Sql, C, Rust, Go,
            Script, Php, Css, PowerShell, Batch, Make, Docker, Hcl, Xml, Markdown, Diff,
        ]
    };

    fn random(seed: &mut u64) -> String {
        (0..rng(seed) % 8)
            .map(|_| PIECES[rng(seed) % PIECES.len()])
            .collect()
    }

    /// Any text at all: the pieces are in order, on whole characters, and none is empty.
    #[test]
    fn pieces_are_well_formed_whatever_the_text_is() {
        let mut seed = 7;
        for language in ALL {
            for _ in 0..300 {
                let lines: Vec<String> = (0..6).map(|_| random(&mut seed)).collect();
                let c = Colours::new(language, lines.iter().map(String::as_str));
                for (i, text) in lines.iter().enumerate() {
                    let mut last = 0;
                    for s in c.of(i, text) {
                        assert!(
                            s.at.start >= last && s.at.end > s.at.start,
                            "{language:?} {lines:?}"
                        );
                        assert!(text.get(s.at.clone()).is_some(), "{language:?} {lines:?}");
                        last = s.at.end;
                    }
                }
            }
        }
    }

    /// After any changes the colours are those of a text opened as it is now.
    #[test]
    fn changes_give_the_same_colours_as_opening_again() {
        let mut seed = 11;
        for language in ALL {
            let mut lines: Vec<String> = (0..20).map(|_| random(&mut seed)).collect();
            let mut c = Colours::new(language, lines.iter().map(String::as_str));
            for _ in 0..200 {
                let mut all: Option<Changed> = None;
                for _ in 0..1 + rng(&mut seed) % 3 {
                    let from = rng(&mut seed) % lines.len();
                    let old = (from + 1 + rng(&mut seed) % 3).min(lines.len());
                    let new: Vec<String> = (0..1 + rng(&mut seed) % 3)
                        .map(|_| random(&mut seed))
                        .collect();
                    let one = Changed {
                        from,
                        old,
                        new: from + new.len(),
                    };
                    lines.splice(from..old, new);
                    all = Some(all.map_or(one, |a| a.then(one)));
                }
                let all = all.expect("one at least");
                let done = c.changed_by(all, rng(&mut seed) % 60, |l| &lines[l]);
                assert_eq!(c.starts.len(), lines.len() + 1);
                // Not always gone through to the end before the next change.
                if !done && !rng(&mut seed).is_multiple_of(3) {
                    continue;
                }
                assert!(c.go_on(usize::MAX, |l| &lines[l]));
                let again = Colours::new(language, lines.iter().map(String::as_str));
                assert_eq!(c.starts, again.starts, "{language:?} {lines:?}");
            }
        }
    }
}
