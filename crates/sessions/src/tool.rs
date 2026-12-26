//! External tools (SESS-115): a program of the user's with parts of a session as arguments, such as
//! `wireshark -k -f "host ${host}"`.
//!
//! A session's fields can come from an imported or shared file, so they are not trusted: each goes into one argument
//! and never makes a new one, can't turn an argument into an option, and holds no character a shell would act on, in
//! case the user's program is one (`cmd /c …`). No variable gives a password.

use crate::{Entry, Kind};

/// The variables, as they are written.
pub const VARIABLES: [&str; 5] = ["${host}", "${port}", "${user}", "${name}", "${folder}"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// No program.
    Empty,
    /// The program itself has a variable: a session must not choose what runs.
    Program,
    /// `${…}` that isn't one of [`VARIABLES`].
    Unknown(String),
    /// The session has no such field.
    Missing(&'static str),
    /// The field has characters that aren't passed on.
    Unsafe(&'static str),
}

/// The port a session of this kind uses when it names none.
fn usual_port(kind: Kind) -> Option<u16> {
    match kind {
        Kind::Ssh | Kind::Mosh => Some(22),
        Kind::Telnet => Some(crate::TELNET_PORT),
        Kind::Rdp => Some(3389),
        Kind::Vnc => Some(5900),
        Kind::Ftp => Some(crate::ftp::DEFAULT_PORT),
        Kind::Web | Kind::S3 | Kind::Local | Kind::Serial => None,
    }
}

fn value(name: &str, e: &Entry) -> Result<String, Problem> {
    let strict = |key: &'static str, v: &str, signs: &str| match v {
        "" => Err(Problem::Missing(key)),
        v if v.chars().all(|c| c.is_alphanumeric() || signs.contains(c)) => Ok(v.to_owned()),
        _ => Err(Problem::Unsafe(key)),
    };
    // Only labels: what can't go is left out, and the tool still starts.
    let label = |key: &'static str, v: &str| match v {
        "" => Err(Problem::Missing(key)),
        v => Ok((v.chars())
            .map(|c| match c {
                c if c.is_alphanumeric() || "._- ".contains(c) => c,
                _ => '_',
            })
            .collect()),
    };
    match name {
        "host" => strict("${host}", &e.host, "._-:"),
        "user" => strict("${user}", e.user.as_deref().unwrap_or(""), "._-@\\+"),
        "port" => (e.port.or(usual_port(e.kind)))
            .map(|p| p.to_string())
            .ok_or(Problem::Missing("${port}")),
        "name" => label("${name}", &e.name),
        "folder" => label("${folder}", &e.folder.join(" - ")),
        other => Err(Problem::Unknown(format!("${{{other}}}"))),
    }
}

/// The command for `e`: `words` with the variables filled in, one argument each as before.
pub fn fill(words: &[String], e: &Entry) -> Result<Vec<String>, Problem> {
    let Some(program) = words.first().filter(|p| !p.is_empty()) else {
        return Err(Problem::Empty);
    };
    if program.contains("${") {
        return Err(Problem::Program);
    }
    let mut out = vec![program.clone()];
    for word in &words[1..] {
        let mut made = String::new();
        let mut rest = word.as_str();
        while let Some((before, after)) = rest.split_once("${") {
            let (name, after) =
                (after.split_once('}')).ok_or_else(|| Problem::Unknown(format!("${{{after}")))?;
            made.push_str(before);
            let v = value(name, e)?;
            if made.is_empty() && v.starts_with('-') {
                let key = VARIABLES.into_iter().find(|k| k[2..].starts_with(name));
                return Err(Problem::Unsafe(key.unwrap_or_default()));
            }
            made.push_str(&v);
            rest = after;
        }
        made.push_str(rest);
        out.push(made);
    }
    Ok(out)
}

/// The command as one line for showing: words with spaces or nothing in them are quoted.
pub fn shown(words: &[String]) -> String {
    (words.iter())
        .map(|w| match w.is_empty() || w.contains(char::is_whitespace) {
            true => format!("\"{w}\""),
            false => w.clone(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &[&str]) -> Vec<String> {
        s.iter().map(|w| (*w).to_owned()).collect()
    }

    fn entry() -> Entry {
        Entry {
            name: "Core (old) & more".into(),
            host: "2001:db8::1".into(),
            user: Some("ACME\\admin".into()),
            folder: vec!["East".into(), "Lab".into()],
            ..Default::default()
        }
    }

    #[test]
    fn variables_fill_arguments_and_never_make_new_ones() {
        let e = entry();
        let got = fill(
            &words(&[
                "prog",
                "sftp://${user}@${host}:${port}",
                "-t",
                "${name}",
                "x${folder}y",
                "$1",
            ]),
            &e,
        );
        assert_eq!(
            got,
            Ok(words(&[
                "prog",
                "sftp://ACME\\admin@2001:db8::1:22",
                "-t",
                "Core _old_ _ more",
                "xEast - Laby",
                "$1"
            ]))
        );
        assert_eq!(shown(&got.expect("filled"))[..5], *"prog ");
        assert_eq!(shown(&words(&["a", "b c", ""])), "a \"b c\" \"\"");
    }

    #[test]
    fn a_session_cannot_add_options_or_shell_signs() {
        for host in [
            "a;b", "a&b", "$(x)", "a b", "a|b", "%PATH%", "a`b", "a\"b", "a\nb", "a'b", "a>b",
        ] {
            let e = Entry {
                host: host.into(),
                ..entry()
            };
            assert_eq!(
                fill(&words(&["ping", "${host}"]), &e),
                Err(Problem::Unsafe("${host}")),
                "{host}"
            );
            // As a label it goes without them.
            let e = Entry {
                name: host.into(),
                ..entry()
            };
            let got = fill(&words(&["echo", "${name}"]), &e).expect("a label");
            assert!(
                !got[1].contains(|c: char| ";&$()|%`\"'\n>".contains(c)),
                "{got:?}"
            );
        }
        let e = Entry {
            name: "--evil".into(),
            host: "-x".into(),
            ..entry()
        };
        assert_eq!(
            fill(&words(&["p", "${name}"]), &e),
            Err(Problem::Unsafe("${name}"))
        );
        assert_eq!(
            fill(&words(&["p", "${host}"]), &e),
            Err(Problem::Unsafe("${host}"))
        );
        // Behind text of the user's own it can't be an option.
        assert_eq!(
            fill(&words(&["p", "--t=${name}"]), &e),
            Ok(words(&["p", "--t=--evil"]))
        );
    }

    #[test]
    fn what_is_wrong_is_named() {
        let e = Entry {
            user: None,
            ..entry()
        };
        assert_eq!(fill(&[], &e), Err(Problem::Empty));
        assert_eq!(fill(&words(&["${host}"]), &e), Err(Problem::Program));
        assert_eq!(
            fill(&words(&["p", "${user}"]), &e),
            Err(Problem::Missing("${user}"))
        );
        assert_eq!(
            fill(&words(&["p", "${password}"]), &e),
            Err(Problem::Unknown("${password}".into()))
        );
        assert_eq!(
            fill(&words(&["p", "${host"]), &e),
            Err(Problem::Unknown("${host".into()))
        );
        for v in VARIABLES {
            assert!(
                !matches!(fill(&words(&["p", v]), &entry()), Err(Problem::Unknown(_))),
                "{v}"
            );
        }
    }
}
