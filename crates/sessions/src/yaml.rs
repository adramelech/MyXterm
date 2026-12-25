//! The part of YAML that programs write for their settings (js-yaml's block style), read into a JSON value: block
//! maps and lists, plain and quoted scalars, block texts (`|`, `>`), one-line `[…]` lists and empty `{}`.
//!
//! Security (REG-025, untrusted input): anchors, aliases and tags are never followed (an alias reads as empty, so
//! nothing can be expanded); depth, lines and values are bounded; anything else it doesn't know is an error.

use serde_json::{Map, Value};

const MAX_DEPTH: usize = 32;
const MAX_LINES: usize = 500_000;
/// An indent no line is deeper than (one is added to it).
const NO_BLOCK: usize = usize::MAX - 1;

pub(crate) struct Document {
    pub value: Value,
    /// Aliases that were read as empty.
    pub aliases: usize,
}

struct Reader<'a> {
    lines: Vec<&'a str>,
    at: usize,
    aliases: usize,
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start_matches(' ').len()
}

fn blank(l: &str) -> bool {
    let t = l.trim();
    t.is_empty() || t.starts_with('#') || t == "---" || t == "..."
}

fn item(t: &str) -> Option<&str> {
    if t == "-" {
        Some("")
    } else {
        t.strip_prefix("- ")
    }
}

/// `key: rest` at the start of a line's text.
fn entry(t: &str) -> Option<(String, &str)> {
    let (key, rest) = match t.chars().next()? {
        q @ ('"' | '\'') => {
            let (key, used) = quoted(t, q)?;
            let rest = t[used..].trim_start().strip_prefix(':')?;
            (key, rest)
        }
        '[' | '{' => return None,
        _ => {
            let at = t
                .match_indices(':')
                .find(|(i, _)| t[i + 1..].is_empty() || t[i + 1..].starts_with(' '))?
                .0;
            (t[..at].trim_end().to_string(), &t[at + 1..])
        }
    };
    (rest.is_empty() || rest.starts_with(' ')).then(|| (key, rest.trim()))
}

/// A quoted scalar at the start of `t`: its text and how many bytes it took.
fn quoted(t: &str, q: char) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut chars = t.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c == q {
            if q == '\'' && chars.peek().is_some_and(|(_, n)| *n == '\'') {
                chars.next();
                out.push('\'');
                continue;
            }
            return Some((out, i + 1));
        }
        if c != '\\' || q == '\'' {
            out.push(c);
            continue;
        }
        let (_, e) = chars.next()?;
        let digits = match e {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => 0,
        };
        if digits > 0 {
            let mut hex = String::new();
            for _ in 0..digits {
                hex.push(chars.next()?.1);
            }
            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
        } else {
            out.push(match e {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                other => other,
            });
        }
    }
    None
}

fn plain(t: &str) -> Value {
    match t {
        "" | "~" | "null" | "Null" | "NULL" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => match t.parse::<i64>() {
            Ok(n) => Value::from(n),
            Err(_) => Value::String(t.to_string()),
        },
    }
}

impl<'a> Reader<'a> {
    /// The indent and text of the next line that says something.
    fn peek(&mut self) -> Option<(usize, &'a str)> {
        while let Some(l) = self.lines.get(self.at) {
            if !blank(l) {
                return Some((indent(l), l.trim_start_matches(' ').trim_end()));
            }
            self.at += 1;
        }
        None
    }

    fn bad(&self) -> String {
        format!("line {} can't be read", self.at + 1)
    }

    /// The block that starts at the next line, if it is indented at least `min`.
    fn block(&mut self, min: usize, depth: usize) -> Result<Value, String> {
        let Some((n, t)) = self.peek() else {
            return Ok(Value::Null);
        };
        if n < min {
            return Ok(Value::Null);
        }
        if depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        if item(t).is_some() {
            self.list(n, depth)
        } else if entry(t).is_some() {
            let mut map = Map::new();
            self.map(n, depth, &mut map)?;
            Ok(Value::Object(map))
        } else {
            self.at += 1;
            self.scalar(t, n, depth)
        }
    }

    fn list(&mut self, n: usize, depth: usize) -> Result<Value, String> {
        // `value_of` comes here without passing `block`.
        if depth > MAX_DEPTH {
            return Err("nested too deeply".into());
        }
        let mut out = Vec::new();
        while let Some((i, t)) = self.peek() {
            let Some(rest) = item(t).filter(|_| i == n) else {
                if i > n {
                    return Err(self.bad());
                }
                break;
            };
            let rest = rest.trim_start();
            self.at += 1;
            let inner = n + t.len() - rest.len();
            out.push(if rest.is_empty() {
                self.block(n + 1, depth + 1)?
            } else if let Some((key, value)) = entry(rest) {
                // `- key: value`: a map whose other keys are under `key`.
                let mut map = Map::new();
                let v = self.value_of(value, inner, depth + 1)?;
                map.insert(key, v);
                if self.peek().is_some_and(|(i, _)| i == inner) {
                    self.map(inner, depth + 1, &mut map)?;
                }
                Value::Object(map)
            } else {
                self.scalar(rest, n, depth)?
            });
        }
        Ok(Value::Array(out))
    }

    fn map(&mut self, n: usize, depth: usize, map: &mut Map<String, Value>) -> Result<(), String> {
        while let Some((i, t)) = self.peek() {
            if i != n || item(t).is_some() {
                if i > n {
                    return Err(self.bad());
                }
                break;
            }
            let (key, rest) = entry(t).ok_or_else(|| self.bad())?;
            self.at += 1;
            let v = self.value_of(rest, n, depth)?;
            map.insert(key, v);
        }
        Ok(())
    }

    /// What follows `key:`; `n` is the key's indent.
    fn value_of(&mut self, rest: &str, n: usize, depth: usize) -> Result<Value, String> {
        if !rest.is_empty() {
            return self.scalar(rest, n, depth);
        }
        // A list may stand at its key's own indent.
        match self.peek() {
            Some((i, t)) if i == n && item(t).is_some() => self.list(n, depth + 1),
            _ => self.block(n + 1, depth + 1),
        }
    }

    /// A scalar that starts with `t`; lines indented deeper than `n` belong to it.
    fn scalar(&mut self, t: &str, n: usize, depth: usize) -> Result<Value, String> {
        let mut t = t;
        // An anchor or a tag names the value that follows: skipped, never followed.
        while t.starts_with(['&', '!']) {
            t = t.split_once(' ').map_or("", |(_, r)| r.trim_start());
            if t.is_empty() {
                return self.value_of("", n, depth);
            }
        }
        if t.starts_with('*') {
            self.aliases += 1;
            return Ok(Value::Null);
        }
        match t.chars().next() {
            Some('|' | '>') => Ok(Value::String(self.text(n, t.starts_with('>')))),
            Some(q @ ('"' | '\'')) => {
                let mut all = t.to_string();
                let mut look = true;
                loop {
                    if look && let Some((s, used)) = quoted(&all, q) {
                        let after = all[used..].trim_start();
                        return if after.is_empty() || after.starts_with('#') {
                            Ok(Value::String(s))
                        } else {
                            Err(self.bad())
                        };
                    }
                    // A long quoted text goes on over the next lines.
                    let next = self.lines.get(self.at).filter(|l| indent(l) > n);
                    let Some(next) = next else {
                        return Err(self.bad());
                    };
                    self.at += 1;
                    all.push(' ');
                    all.push_str(next.trim());
                    // Only a line with the quote in it can end the text.
                    look = next.contains(q);
                    if all.len() > 64 * 1024 {
                        return Err(self.bad());
                    }
                }
            }
            Some('[') => {
                let inner = t
                    .strip_prefix('[')
                    .and_then(|r| r.strip_suffix(']'))
                    .ok_or_else(|| self.bad())?;
                let mut out = Vec::new();
                for part in inner.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    if part.starts_with(['[', '{']) {
                        return Err(self.bad());
                    }
                    out.push(self.scalar(part, NO_BLOCK, depth)?);
                }
                Ok(Value::Array(out))
            }
            Some('{') if t == "{}" => Ok(Value::Object(Map::new())),
            Some('{') => Err(self.bad()),
            _ => Ok(plain(t.split(" #").next().unwrap_or(t).trim_end())),
        }
    }

    /// The lines of a `|` or `>` text.
    fn text(&mut self, n: usize, folded: bool) -> String {
        let mut parts = Vec::new();
        while let Some(l) = self.lines.get(self.at) {
            if !l.trim().is_empty() && indent(l) <= n {
                break;
            }
            parts.push(l.trim());
            self.at += 1;
        }
        parts
            .join(if folded { " " } else { "\n" })
            .trim()
            .to_string()
    }
}

pub(crate) fn parse(text: &str) -> Result<Document, String> {
    let lines: Vec<&str> = text.lines().take(MAX_LINES + 1).collect();
    if lines.len() > MAX_LINES {
        return Err("too many lines".into());
    }
    let mut r = Reader {
        lines,
        at: 0,
        aliases: 0,
    };
    let value = r.block(0, 0)?;
    if r.peek().is_some() {
        return Err(r.bad());
    }
    Ok(Document {
        value,
        aliases: r.aliases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lists_in_lists_are_bounded_too() {
        let deep: String = (0..3000)
            .map(|k| format!("{}- a:\n", "  ".repeat(k)))
            .collect();
        assert_eq!(parse(&deep).err().as_deref(), Some("nested too deeply"));
    }

    #[test]
    fn an_anchor_inside_a_one_line_list_takes_nothing_from_below() {
        let d = parse("a: [&x, 1]\nb: 2\n").expect("parses");
        assert_eq!(d.value, serde_json::json!({"a": [null, 1], "b": 2}));
    }

    #[test]
    fn a_quoted_text_over_many_lines() {
        let d = parse("a: \"one\n  two\n  three\"\nb: 2\n").expect("parses");
        assert_eq!(d.value, serde_json::json!({"a": "one two three", "b": 2}));
    }

    #[test]
    fn the_block_style() {
        let text = "# c\nversion: 7\nlist:\n  - id: 'a:1'\n    n: \"x\\ty\"\n    keys:\n    - file:///k\n    t: >-\n      one\n      two\n  - plain # c\nflow: [1, a]\nempty: {}\nnone:\n";
        assert_eq!(
            parse(text).expect("yaml").value,
            json!({"version": 7, "list": [{"id": "a:1", "n": "x\ty", "keys": ["file:///k"], "t": "one two"},
                "plain"], "flow": [1, "a"], "empty": {}, "none": null})
        );
    }

    #[test]
    fn aliases_are_never_expanded() {
        let bomb = "a: &a [x, x]\nb: &b\n  - *a\n  - *a\nc: *b\n";
        let d = parse(bomb).expect("yaml");
        assert_eq!(d.aliases, 3);
        assert_eq!(d.value["c"], Value::Null);
        let deep: String = (0..200).map(|i| format!("{}k:\n", " ".repeat(i))).collect();
        assert!(parse(&deep).is_err());
        assert!(parse(&"- ".repeat(100_000)).is_ok());
    }
}
