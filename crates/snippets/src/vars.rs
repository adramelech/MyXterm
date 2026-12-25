//! `{{name}}` and `{{name=default}}` in a snippet's text.
//!
//! A name is letters, digits, `_`, `-` and single spaces, and starts with a letter. Everything else between braces is
//! text as it stands, so `docker ps --format '{{.Names}}'` needs no care. `\{{` is always `{{`.

/// Longest variable name, in characters.
const MAX_VAR: usize = 40;

/// A variable, once, however often the text uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    pub name: String,
    /// The first default the text gives it, or empty.
    pub default: String,
}

/// A piece of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    Text(&'a str),
    Var { name: &'a str, default: &'a str },
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(char::is_alphabetic)
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        && !s.contains("  ")
        && s.chars().count() <= MAX_VAR
}

/// The inside of `{{…}}` as a variable.
fn var(inside: &str) -> Option<Part<'_>> {
    let (name, default) = inside.split_once('=').unwrap_or((inside, ""));
    let name = name.trim();
    // `}` in a default would leave the reader guessing where it ends.
    (is_name(name) && !default.contains(['{', '}', '\n'])).then_some(Part::Var { name, default })
}

/// The text in pieces, in order.
pub fn parts(text: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    // Start of the text not yet in `out`, and where to look from.
    let (mut from, mut at) = (0, 0);
    while let Some(i) = text[at..].find("{{").map(|i| at + i) {
        if text[from..i].ends_with('\\') {
            if i - 1 > from {
                out.push(Part::Text(&text[from..i - 1]));
            }
            out.push(Part::Text("{{"));
            (from, at) = (i + 2, i + 2);
            continue;
        }
        let found = text[i + 2..]
            .find("}}")
            .and_then(|n| Some((var(&text[i + 2..i + 2 + n])?, i + n + 4)));
        match found {
            Some((v, end)) => {
                if i > from {
                    out.push(Part::Text(&text[from..i]));
                }
                out.push(v);
                (from, at) = (end, end);
            }
            // One further: `{{{name}}` still has a variable in it.
            None => at = i + 1,
        }
    }
    if from < text.len() {
        out.push(Part::Text(&text[from..]));
    }
    out
}

/// The variables, in the order they first appear.
pub fn variables(text: &str) -> Vec<Var> {
    let mut out: Vec<Var> = Vec::new();
    for p in parts(text) {
        let Part::Var { name, default } = p else {
            continue;
        };
        match out.iter_mut().find(|v| v.name == name) {
            Some(v) if v.default.is_empty() => v.default = default.to_owned(),
            Some(_) => {}
            None => out.push(Var {
                name: name.to_owned(),
                default: default.to_owned(),
            }),
        }
    }
    out
}

/// The text with each variable replaced by what `value` says for its name. Values go in as they are: nothing is
/// quoted, and a `{{…}}` inside a value stays text.
pub fn fill<'v>(text: &str, value: impl Fn(&str) -> &'v str) -> String {
    let mut out = String::with_capacity(text.len());
    for p in parts(text) {
        out.push_str(match p {
            Part::Text(t) => t,
            Part::Var { name, .. } => value(name),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        variables(text).into_iter().map(|v| v.name).collect()
    }

    #[test]
    fn variables_are_found_once_with_their_first_default() {
        let t = "ssh {{user=root}}@{{host}} -p {{port=22}} # {{host=web1}} {{ user }}";
        let v = variables(t);
        let v: Vec<_> = v.iter().map(|v| (&*v.name, &*v.default)).collect();
        assert_eq!(v, [("user", "root"), ("host", "web1"), ("port", "22")]);
        let out = fill(t, |n| match n {
            "user" => "ops",
            "host" => "{{port}}; $(id)",
            _ => "2222",
        });
        assert_eq!(out, "ssh ops@{{port}}; $(id) -p 2222 # {{port}}; $(id) ops");
        assert_eq!(names("tail -n {{число строк=50}} x"), ["число строк"]);
    }

    #[test]
    fn templates_of_other_tools_stay_text() {
        for t in [
            "docker ps --format '{{.Names}}'",
            "docker inspect -f '{{json .State}}' x",
            "echo {{ }} {{}} {{1a}} {{a.b}} {{a|b}}",
            "awk '{{print $1}}'",
            "{{open",
            "{{a\nb}}",
            "{{a={x}}}",
            "}} {{",
        ] {
            assert_eq!(variables(t), [], "{t}");
            assert_eq!(fill(t, |_| unreachable!()), t);
        }
        // One that would be a variable, kept as text.
        assert_eq!(fill(r"{{if .X}}a\{{end}}", |_| "?"), "{{if .X}}a{{end}}");
        assert_eq!(names(r"\{{a}} {{b}}"), ["b"]);
        assert_eq!(fill("{{{a}}}", |_| "x"), "{x}");
        assert_eq!(names(&format!("{{{{{}}}}}", "a".repeat(41))), [""; 0]);
    }

    #[test]
    fn any_text_splits_without_loss() {
        // Every string over a small alphabet: the pieces, put together again, are the text.
        let abc = ['{', '}', '\\', 'a', '=', 'я'];
        for n in 0..6u32.pow(6) {
            let mut n = n;
            let t: String = (0..6)
                .map(|_| {
                    let c = abc[(n % 6) as usize];
                    n /= 6;
                    c
                })
                .collect();
            let back: String = parts(&t)
                .into_iter()
                .map(|p| match p {
                    Part::Text(s) => s.to_owned(),
                    Part::Var { name, default: "" } => format!("{{{{{name}}}}}"),
                    Part::Var { name, default } => format!("{{{{{name}={default}}}}}"),
                })
                .collect();
            let want = t.replace("\\{{", "{{");
            assert_eq!(back.replace("=}}", "}}"), want.replace("=}}", "}}"), "{t}");
        }
    }
}
