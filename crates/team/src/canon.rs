//! The one form of a file's content: what is signed and hashed. Not the bytes of the file, because git may change its line
//! ends, and not a library's JSON, because an update of the library could then void every signature of every team.

use toml::{Table, Value};

/// Tables and lists inside each other.
pub const MAX_DEPTH: usize = 8;
/// The largest whole number every reader keeps exactly.
pub const MAX_INT: i64 = 1 << 53;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadForm {
    /// Not UTF-8, or not TOML (a key twice is no TOML either).
    Toml,
    Depth,
    /// A number with a point, a date, or a number beyond [`MAX_INT`].
    Value,
}

/// Reads a file's text. `bytes` has its limit already.
pub fn parse(bytes: &[u8]) -> Result<Table, BadForm> {
    let text = std::str::from_utf8(bytes).map_err(|_| BadForm::Toml)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    toml::from_str(text).map_err(|_| BadForm::Toml)
}

/// JSON with the keys in byte order and no spaces.
pub fn canon(t: &Table) -> Result<String, BadForm> {
    let mut out = String::new();
    table(t, 1, &mut out)?;
    Ok(out)
}

fn table(t: &Table, depth: usize, out: &mut String) -> Result<(), BadForm> {
    if depth > MAX_DEPTH {
        return Err(BadForm::Depth);
    }
    // The map may keep the file's order when another crate asks `toml` for that.
    let mut items: Vec<(&String, &Value)> = t.iter().collect();
    items.sort_unstable_by_key(|(k, _)| k.as_bytes());
    out.push('{');
    for (n, (k, v)) in items.into_iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        text(k, out);
        out.push(':');
        value(v, depth, out)?;
    }
    out.push('}');
    Ok(())
}

fn value(v: &Value, depth: usize, out: &mut String) -> Result<(), BadForm> {
    match v {
        Value::String(s) => text(s, out),
        Value::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Integer(i) if (-MAX_INT..=MAX_INT).contains(i) => out.push_str(&i.to_string()),
        Value::Integer(_) | Value::Float(_) | Value::Datetime(_) => return Err(BadForm::Value),
        Value::Table(t) => table(t, depth + 1, out)?,
        Value::Array(a) => {
            if depth + 1 > MAX_DEPTH {
                return Err(BadForm::Depth);
            }
            out.push('[');
            for (n, x) in a.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                value(x, depth + 1, out)?;
            }
            out.push(']');
        }
    }
    Ok(())
}

fn text(s: &str, out: &mut String) {
    use std::fmt::Write as _;
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another result voids the signatures of every team there is. If this fails, the library or this file changed: go back.
    #[test]
    fn the_form_is_fixed() {
        let mut t = Table::new();
        let all: String = (0u8..0x20).map(char::from).collect();
        t.insert("z".into(), Value::String(format!("{all}\u{7f}\"\\/")));
        t.insert(
            "a b".into(),
            Value::String("é 漢 \u{1f600} \u{2028}".into()),
        );
        t.insert("B".into(), Value::Integer(-MAX_INT));
        let inner = Table::from_iter([("y".to_owned(), Value::Boolean(false))]);
        let list = vec![Value::Table(inner), Value::Array(Vec::new())];
        t.insert("é".into(), Value::Array(list));
        // Through the file and back, as it happens for real.
        let t = parse(toml::to_string(&t).unwrap().as_bytes()).unwrap();
        let hex: String = (0..0x20).map(|n| format!("\\u{n:04x}")).collect();
        let want = format!(
            "{{\"B\":-9007199254740992,\"a b\":\"é 漢 \u{1f600} \u{2028}\",\"z\":\"{hex}\u{7f}\\\"\\\\/\",\"é\":[{{\"y\":false}},[]]}}"
        );
        assert_eq!(canon(&t).unwrap(), want);
        assert_eq!(
            crate::sha(want.as_bytes()),
            "3d2f002a10accfb0837c801a20fd3e0b4669861347e72fac1f103b4909134874"
        );
    }

    #[test]
    fn what_has_no_single_form_is_refused() {
        let c = |s: &str| parse(s.as_bytes()).and_then(|t| canon(&t));
        assert_eq!(c("a = 1.5"), Err(BadForm::Value));
        assert_eq!(c("a = 2026-12-26T18:00:00Z"), Err(BadForm::Value));
        assert_eq!(c("a = 9007199254740993"), Err(BadForm::Value));
        assert_eq!(c("a = 1\na = 2"), Err(BadForm::Toml));
        assert_eq!(c("[a.b.c.d.e.f.g.h]\nx = 1"), Err(BadForm::Depth));
        assert!(c("[a.b.c.d.e.f.g]\nx = 1").is_ok());
        assert_eq!(c("a = [[[[[[[[1]]]]]]]]"), Err(BadForm::Depth));
        assert!(c(&format!("a = {}{}", "[".repeat(30_000), "]".repeat(30_000))).is_err());
        assert_eq!(parse(b"a = '\xff'"), Err(BadForm::Toml));
    }

    #[test]
    fn line_ends_comments_and_order_change_nothing() {
        let a = parse(b"b = 1\na = 'x'\n[c]\nd = true\n").unwrap();
        let b = parse("\u{feff}# note\r\na = \"x\"\r\nb = 1\r\nc.d = true\r\n".as_bytes()).unwrap();
        assert_eq!(canon(&a).unwrap(), canon(&b).unwrap());
    }
}
