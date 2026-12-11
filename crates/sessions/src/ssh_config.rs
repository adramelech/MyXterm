//! Read-only OpenSSH client config import (SSH-011, v1.0 scope: one-way import; MyXterm never writes `~/.ssh/config`).
//!
//! Supported: `Host` blocks (an entry per concrete name; wildcard and negated patterns make no entry of their own, but
//! their values apply to the hosts they match, as in OpenSSH), `HostName`, `User`, `Port`, `ProxyJump`, `ProxyCommand`
//! (as an argv list; a host whose ProxyCommand needs a shell is not imported, never imported without it),
//! `IdentityFile`, and `Include` (relative to `~/.ssh`, `~` expansion, `*` in the last path component), with a depth
//! limit. Unsupported directives are reported, not dropped silently.

use crate::{Entry, Origin};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Import {
    pub entries: Vec<Entry>,
    /// Directives we saw but don't apply (shown in the import summary instead of being silently dropped).
    pub unsupported: Vec<String>,
    pub files_read: Vec<PathBuf>,
}

#[derive(Default, Clone)]
struct Block {
    patterns: Vec<String>,
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    route: Option<Route>,
    identity_file: Option<String>,
}

/// How a host is reached. `ProxyJump` and `ProxyCommand` share one slot: the first one obtained wins, as in OpenSSH.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Jump(String),
    /// The ProxyCommand line as written (turned into an argv list, or refused, when the entry is built).
    Command(String),
    /// `ProxyJump none` / `ProxyCommand none`: connect directly.
    Direct,
}

fn expand_tilde(p: &str, home: &Path) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

fn glob_last(path: &Path) -> Vec<PathBuf> {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return vec![];
    };
    if !name.contains('*') {
        return vec![path.to_path_buf()];
    }
    let (pre, post) = name.split_once('*').unwrap_or((name, ""));
    let Some(dir) = path.parent() else {
        return vec![];
    };
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(pre) && n.ends_with(post))
        })
        .collect();
    out.sort();
    out
}

/// Parses `text` (the content of `file`), following `Include`s, and adds one entry per concrete `Host` name. Every
/// value of an entry is resolved as OpenSSH does for that name: all `Host` blocks whose patterns match it (wildcards,
/// `!` negation) are read in order and the first value obtained wins, so `Host *` / `Host *.lab` defaults apply too
/// (issue #205: a jump host set by a wildcard block, or by ProxyCommand, must never be bypassed).
pub fn parse(text: &str, home: &Path, depth: u8, import: &mut Import) {
    let mut blocks = Vec::new();
    collect(text, home, depth, import, &mut blocks);
    build_entries(&blocks, import);
}

fn note(import: &mut Import, d: String) {
    if !import.unsupported.contains(&d) {
        import.unsupported.push(d);
    }
}

/// Reads `text` into `blocks` in file order; an `Include` is read in place.
fn collect(text: &str, home: &Path, depth: u8, import: &mut Import, blocks: &mut Vec<Block>) {
    let mut current: Option<Block> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, raw_value) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (
                k.to_ascii_lowercase(),
                v.trim().trim_start_matches('=').trim().to_string(),
            ),
            None => continue,
        };
        let value = raw_value.trim_matches('"').to_string();
        match key.as_str() {
            "host" => {
                if let Some(b) = current.take() {
                    blocks.push(b);
                }
                current = Some(Block {
                    patterns: value.split_whitespace().map(str::to_string).collect(),
                    ..Default::default()
                });
            }
            "match" => {
                if let Some(b) = current.take() {
                    blocks.push(b);
                }
                note(import, "Match blocks (skipped)".into());
            }
            "include" if depth < 8 => {
                // In place: the lines before the Include, the included blocks, then the rest of this Host block.
                let patterns = current.as_ref().map(|b| b.patterns.clone());
                if let Some(b) = current.take() {
                    blocks.push(b);
                }
                for pattern in value.split_whitespace() {
                    let p = expand_tilde(pattern, home);
                    let p = if p.is_absolute() {
                        p
                    } else {
                        home.join(".ssh").join(p)
                    };
                    for file in glob_last(&p) {
                        if let Ok(t) = std::fs::read_to_string(&file) {
                            import.files_read.push(file);
                            collect(&t, home, depth + 1, import, blocks);
                        }
                    }
                }
                current = patterns.map(|patterns| Block {
                    patterns,
                    ..Default::default()
                });
            }
            _ => {
                let Some(b) = current.as_mut() else { continue };
                match key.as_str() {
                    "hostname" => {
                        b.host_name.get_or_insert(value);
                    }
                    "user" => {
                        b.user.get_or_insert(value);
                    }
                    "port" => {
                        if b.port.is_none() {
                            b.port = value.parse().ok();
                        }
                    }
                    "proxyjump" => {
                        b.route
                            .get_or_insert(if value.eq_ignore_ascii_case("none") {
                                Route::Direct
                            } else {
                                Route::Jump(value)
                            });
                    }
                    "proxycommand" => {
                        b.route
                            .get_or_insert(if raw_value.eq_ignore_ascii_case("none") {
                                Route::Direct
                            } else {
                                Route::Command(raw_value)
                            });
                    }
                    "identityfile" => {
                        b.identity_file.get_or_insert(value);
                    }
                    other => note(import, format!("{other} (not applied)")),
                }
            }
        }
    }
    if let Some(b) = current.take() {
        blocks.push(b);
    }
}

/// OpenSSH's `Host` matching: some pattern matches `name` and no `!pattern` does (case-insensitive, `*` and `?`).
fn host_matches(patterns: &[String], name: &str) -> bool {
    let mut hit = false;
    for p in patterns {
        if let Some(neg) = p.strip_prefix('!') {
            if glob(neg, name) {
                return false;
            }
        } else if glob(p, name) {
            hit = true;
        }
    }
    hit
}

fn glob(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

/// A ProxyCommand line as an argv list, without a shell: words split on whitespace, `'…'` and `"…"` quote a word.
/// Anything a shell would interpret (pipes, `;`, `&`, redirections, `$`, backquotes, backslashes, globs) is refused,
/// as is a token other than `%h %p %r %%` (see [`crate::validate_proxy_command`]).
pub(crate) fn proxy_argv(line: &str) -> Result<Vec<String>, String> {
    let mut argv = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some(q) if q == c => break,
                        Some('$' | '`' | '\\') if c == '"' => {
                            return Err("shell expansion inside quotes".into());
                        }
                        Some(x) => word.push(x),
                        None => return Err("an unclosed quote".into()),
                    }
                }
            }
            '|' | ';' | '&' | '<' | '>' | '$' | '`' | '\\' | '(' | ')' | '*' | '?' | '[' | ']'
            | '{' | '}' | '~' | '#' => {
                return Err(format!("`{c}` needs a shell, and MyXterm never runs one"));
            }
            c if c.is_whitespace() => {
                if in_word {
                    argv.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        argv.push(word);
    }
    if argv.first().is_some_and(|p| p == "exec") {
        argv.remove(0);
    }
    crate::validate_proxy_command(&argv)?;
    Ok(argv)
}

fn build_entries(blocks: &[Block], import: &mut Import) {
    for b in blocks {
        for pat in &b.patterns {
            if pat.contains(['*', '?', '!']) {
                continue; // a default for many hosts, not a destination
            }
            let id = format!("sshcfg:{pat}");
            if import.entries.iter().any(|e| e.id == id) {
                continue;
            }
            let mut r = Block::default();
            for m in blocks.iter().filter(|m| host_matches(&m.patterns, pat)) {
                if r.host_name.is_none() {
                    r.host_name.clone_from(&m.host_name);
                }
                if r.user.is_none() {
                    r.user.clone_from(&m.user);
                }
                if r.port.is_none() {
                    r.port = m.port;
                }
                if r.route.is_none() {
                    r.route.clone_from(&m.route);
                }
                if r.identity_file.is_none() {
                    r.identity_file.clone_from(&m.identity_file);
                }
            }
            let mut entry = Entry {
                id,
                name: pat.clone(),
                folder: vec![],
                host: r.host_name.unwrap_or_else(|| pat.clone()),
                user: r.user,
                port: r.port,
                jump: None,
                identity_file: r.identity_file,
                environment: None,
                notes: None,
                origin: Origin::SshConfig,
                ..Entry::default()
            };
            match r.route {
                None | Some(Route::Direct) => {}
                Some(Route::Jump(j)) => entry.jump = Some(j),
                Some(Route::Command(line)) => match proxy_argv(&line) {
                    Ok(argv) => entry.ssh.proxy_command = argv,
                    Err(why) => {
                        // Never import it without its proxy: connecting directly would go around the jump host.
                        note(
                            import,
                            format!(
                                "{pat}: not imported, its ProxyCommand can't be used without a shell ({why})"
                            ),
                        );
                        continue;
                    }
                },
            }
            import.entries.push(entry);
        }
    }
}

/// Imports `~/.ssh/config` if it exists.
pub fn import_user_config() -> Import {
    let mut import = Import::default();
    let Some(home) = myxterm_paths::home_dir() else {
        return import;
    };
    let path = home.join(".ssh/config");
    if let Ok(text) = std::fs::read_to_string(&path) {
        import.files_read.push(path);
        parse(&text, &home, 0, &mut import);
    }
    import
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_concrete_hosts_and_skips_patterns() {
        let cfg = "
# comment
Host *
    ServerAliveInterval 30
Host fw-edge-01 fw-edge-02
    HostName 10.20.0.1
    User admin
    Port 2222
    ProxyJump jump@bastion
    IdentityFile ~/.ssh/id_fw
Host lab-*
    User lab
Host db03
    HostName=db03.example.internal
";
        let mut imp = Import::default();
        parse(cfg, Path::new("/home/test"), 0, &mut imp);
        let names: Vec<&str> = imp.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["fw-edge-01", "fw-edge-02", "db03"]);
        let fw = &imp.entries[0];
        assert_eq!(
            (fw.host.as_str(), fw.user.as_deref(), fw.port),
            ("10.20.0.1", Some("admin"), Some(2222))
        );
        assert_eq!(fw.jump.as_deref(), Some("jump@bastion"));
        assert_eq!(imp.entries[2].host, "db03.example.internal");
        assert!(
            imp.unsupported
                .iter()
                .any(|u| u.starts_with("serveraliveinterval"))
        );
        assert!(imp.entries.iter().all(|e| e.origin == Origin::SshConfig));
    }

    #[test]
    fn a_proxy_command_is_imported_as_argv_and_never_dropped() {
        // Issue #205.
        let cfg = "
Host bastion
   Hostname some.bastion
   User root
Host srv1.host.srv
   User root
   Hostname 192.0.2.56
   ProxyCommand ssh some.bastion -W %h:%p -l %r
Host piped
   ProxyCommand nc -x proxy:1080 %h %p | cat
Host odd
   ProxyCommand ssh -W %n bastion
Host quoted
   ProxyCommand exec ssh -W \"%h:%p\" bastion
";
        let mut imp = Import::default();
        parse(cfg, Path::new("/home/test"), 0, &mut imp);
        let names: Vec<&str> = imp.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["bastion", "srv1.host.srv", "quoted"]);
        let srv = &imp.entries[1];
        assert_eq!(srv.host, "192.0.2.56");
        assert_eq!(srv.jump, None);
        assert_eq!(
            srv.ssh.proxy_command,
            ["ssh", "some.bastion", "-W", "%h:%p", "-l", "%r"]
        );
        assert_eq!(
            imp.entries[2].ssh.proxy_command,
            ["ssh", "-W", "%h:%p", "bastion"]
        );
        assert!(imp.entries[0].ssh.proxy_command.is_empty());
        for skipped in ["piped: not imported", "odd: not imported"] {
            assert!(
                imp.unsupported.iter().any(|u| u.starts_with(skipped)),
                "{skipped}: {:?}",
                imp.unsupported
            );
        }
    }

    #[test]
    fn wildcard_blocks_apply_to_concrete_hosts_like_openssh() {
        let cfg = "
Host direct
   ProxyJump none
Host db.lab nojump
   User ops
Host *.lab * !nojump
   ProxyJump jb@bastion
   User fallback
   Port 2200
";
        let mut imp = Import::default();
        parse(cfg, Path::new("/home/test"), 0, &mut imp);
        let get = |n: &str| imp.entries.iter().find(|e| e.name == n).expect(n);
        let db = get("db.lab");
        assert_eq!(db.jump.as_deref(), Some("jb@bastion"));
        assert_eq!((db.user.as_deref(), db.port), (Some("ops"), Some(2200)));
        assert_eq!(
            get("direct").jump,
            None,
            "ProxyJump none comes first and wins"
        );
        assert_eq!(get("nojump").jump, None, "!nojump excludes it");
        assert!(host_matches(&["*.LAB".into()], "db.lab"));
        assert!(!host_matches(&["db?".into()], "db"));
    }

    #[test]
    fn proxy_argv_refuses_what_needs_a_shell() {
        for bad in [
            "a | b",
            "a; b",
            "a && b",
            "a > f",
            "a $HOME",
            "a `x`",
            "a \\x",
            "~/bin/p %h",
            "a 'open",
            "a \"$x\"",
            "-oX=y",
            "",
        ] {
            assert!(proxy_argv(bad).is_err(), "{bad}");
        }
        assert_eq!(
            proxy_argv("/usr/bin/nc 'a b' %h %p").unwrap(),
            ["/usr/bin/nc", "a b", "%h", "%p"]
        );
    }

    #[test]
    fn first_value_wins_and_includes_are_followed() {
        let dir = std::env::temp_dir().join(format!("myxterm-sshcfg-{}", std::process::id()));
        let ssh = dir.join(".ssh/conf.d");
        std::fs::create_dir_all(&ssh).expect("mkdir");
        std::fs::write(ssh.join("lab.conf"), "Host lab-r1\n  HostName 192.0.2.10\n")
            .expect("write");
        let cfg = "Include conf.d/*.conf\nHost x\n  User first\n  User second\n";
        let mut imp = Import::default();
        parse(cfg, &dir, 0, &mut imp);
        assert!(
            imp.entries
                .iter()
                .any(|e| e.name == "lab-r1" && e.host == "192.0.2.10")
        );
        assert_eq!(
            imp.entries
                .iter()
                .find(|e| e.name == "x")
                .and_then(|e| e.user.as_deref()),
            Some("first")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
