//! Read-only OpenSSH client config import (SSH-011, v1.0 scope: one-way import; MyXterm never writes `~/.ssh/config`).
//!
//! Supported: `Host` blocks (an entry per concrete name; wildcard and negated patterns make no entry of their own, but
//! their values apply to the hosts they match, as in OpenSSH), `HostName`, `User`, `Port`, `ProxyJump`, `ProxyCommand`
//! (as an argv list; a host whose ProxyCommand needs a shell is not imported, never imported without it),
//! `IdentityFile`, and `Include` (relative to `~/.ssh`, `~` expansion, `*` in the last path component), with a depth
//! limit. `IdentityAgent` is read for the built-in engine's connections ([`identity_agent`]). Unsupported directives are
//! reported, not dropped silently.

mod agent;

pub use agent::{IdentityAgent, Who, identity_agent};

use crate::{Entry, Origin};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Import {
    pub entries: Vec<Entry>,
    /// Hosts not imported because MyXterm can't be sure how OpenSSH would reach them (a ProxyCommand that needs a
    /// shell, a Match block it can't evaluate that sets the route, an invalid Port…): (name, reason). Importing them
    /// without that would connect around the jump host (issue #205), so they are left out and shown to the user.
    pub not_imported: Vec<(String, String)>,
    /// Directives we saw but don't apply (shown in the import summary instead of being silently dropped).
    pub unsupported: Vec<String>,
    pub files_read: Vec<PathBuf>,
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

/// One condition a block of directives applies under.
#[derive(Clone, Debug)]
enum Cond {
    /// `Host` patterns (whitespace-separated, `*` `?` `!`), matched against the name the user typed.
    Host(Vec<String>),
    /// `Match` criteria, all of which must hold.
    Match(Vec<Criterion>),
}

#[derive(Clone, Debug)]
struct Criterion {
    negate: bool,
    kind: Crit,
}

#[derive(Clone, Debug)]
enum Crit {
    All,
    /// `host`: comma-separated patterns against the host name resolved so far.
    Host(Vec<String>),
    /// `originalhost`: comma-separated patterns against the name the user typed.
    OriginalHost(Vec<String>),
    /// `exec`, `user`, `localuser`, `localnetwork`, `canonical`, `tagged`, … : not evaluated here.
    Unknown(String),
}

/// The directives this import understands, in file order.
#[derive(Clone, Debug)]
enum Directive {
    HostName(String),
    User(String),
    Port(String),
    IdentityFile(String),
    CertificateFile(String),
    IdentityAgent(String),
    Jump(String),
    JumpNone,
    /// The ProxyCommand line as written.
    Command(String),
    CommandNone,
    Canonicalize(String),
}

impl Directive {
    fn sets_route_or_target(&self) -> bool {
        !matches!(
            self,
            Directive::User(_)
                | Directive::IdentityFile(_)
                | Directive::CertificateFile(_)
                | Directive::IdentityAgent(_)
        )
    }
}

#[derive(Clone, Debug, Default)]
struct Block {
    conds: Vec<Cond>,
    directives: Vec<Directive>,
}

/// How a host is reached.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Jump(String),
    Command(String),
    Direct,
}

/// Parses `text` (the content of `file`), following `Include`s, and adds one entry per concrete `Host` name. Each
/// entry is resolved the way OpenSSH resolves that name: directives before the first `Host` apply to every host, all
/// matching `Host` and `Match` blocks are read in order and the first value obtained wins, an `Include` is read in
/// place and inherits the enclosing block's condition (issue #205: a jump host must never be bypassed). Where that
/// can't be determined here, the host is not imported (see [`Import::not_imported`]).
pub fn parse(text: &str, home: &Path, depth: u8, import: &mut Import) {
    let mut blocks = Vec::new();
    collect(text, home, depth, &[], import, &mut blocks);
    build_entries(&blocks, import);
}

fn note(import: &mut Import, d: String) {
    if !import.unsupported.contains(&d) {
        import.unsupported.push(d);
    }
}

/// OpenSSH's argument splitting for a config line: ASCII whitespace separates, `"…"` quotes, a word starting with
/// `#` starts a comment.
fn split_args(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            chars.next();
        }
        let Some(&c) = chars.peek() else { break };
        if c == '#' {
            break;
        }
        let mut word = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_whitespace() {
                break;
            }
            chars.next();
            if c == '"' {
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                    word.push(q);
                }
            } else {
                word.push(c);
            }
        }
        out.push(word);
    }
    out
}

/// `Key value`, `Key=value` or `Key = value` → (lower-case key, the rest of the line after it).
fn split_key(line: &str) -> Option<(String, &str)> {
    let end = line.find(|c: char| c.is_ascii_whitespace() || c == '=')?;
    let key = line[..end].to_ascii_lowercase();
    let rest = line[end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
    Some((key, rest))
}

fn parse_match(args: &[String]) -> Vec<Criterion> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (negate, word) = match a.strip_prefix('!') {
            Some(w) => (true, w),
            None => (false, a.as_str()),
        };
        let word = word.to_ascii_lowercase();
        let list = |v: Option<&String>| -> Vec<String> {
            v.map(|v| v.split(',').map(str::to_string).collect())
                .unwrap_or_default()
        };
        let kind = match word.as_str() {
            "all" => Crit::All,
            // `final` blocks apply in a second pass, after the first pass's values are set: not modelled here, so
            // a final block that could set the route leaves the host out (Fable round 2, R2-1).
            "final" | "canonical" => Crit::Unknown(word),
            "host" => Crit::Host(list(it.next())),
            "originalhost" => Crit::OriginalHost(list(it.next())),
            _ => {
                it.next();
                Crit::Unknown(word)
            }
        };
        out.push(Criterion { negate, kind });
    }
    out
}

/// Reads `text` into `blocks` in file order. `guard` is the condition of the block an `Include` appeared in: the
/// included file's leading directives belong to that block, and every block in it applies only when it holds.
fn collect(
    text: &str,
    home: &Path,
    depth: u8,
    guard: &[Cond],
    import: &mut Import,
    blocks: &mut Vec<Block>,
) {
    let mut current = Block {
        conds: guard.to_vec(),
        directives: Vec::new(),
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, rest)) = split_key(line) else {
            continue;
        };
        let args = split_args(rest);
        let value = args.first().cloned().unwrap_or_default();
        match key.as_str() {
            "host" | "match" => {
                blocks.push(std::mem::take(&mut current));
                let mut conds = guard.to_vec();
                conds.push(if key == "host" {
                    Cond::Host(args)
                } else {
                    Cond::Match(parse_match(&args))
                });
                current = Block {
                    conds,
                    directives: Vec::new(),
                };
            }
            "include" => {
                if depth >= 8 {
                    note(import, "Include nested too deep (skipped)".into());
                    continue;
                }
                let conds = current.conds.clone();
                blocks.push(std::mem::take(&mut current));
                for pattern in &args {
                    let p = expand_tilde(pattern, home);
                    let p = if p.is_absolute() {
                        p
                    } else {
                        home.join(".ssh").join(p)
                    };
                    for file in glob_last(&p) {
                        if let Ok(t) = std::fs::read_to_string(&file) {
                            import.files_read.push(file);
                            collect(&t, home, depth + 1, &conds, import, blocks);
                        }
                    }
                }
                current = Block {
                    conds,
                    directives: Vec::new(),
                };
            }
            "hostname" => current.directives.push(Directive::HostName(value)),
            "user" => current.directives.push(Directive::User(value)),
            "port" => current.directives.push(Directive::Port(value)),
            "identityfile" => current.directives.push(Directive::IdentityFile(value)),
            "identityagent" => current.directives.push(Directive::IdentityAgent(value)),
            // A path with `%` tokens is left to OpenSSH: MyXterm takes a certificate path as it is written.
            "certificatefile" if !value.contains('%') => {
                current.directives.push(Directive::CertificateFile(value));
            }
            "proxyjump" => current
                .directives
                .push(if value.eq_ignore_ascii_case("none") {
                    Directive::JumpNone
                } else {
                    Directive::Jump(value)
                }),
            "proxycommand" => {
                // The rest of the line is the command (as OpenSSH takes it); `none` / `"none"` means no proxy.
                current
                    .directives
                    .push(if rest.trim_matches('"').eq_ignore_ascii_case("none") {
                        Directive::CommandNone
                    } else {
                        Directive::Command(rest.to_string())
                    });
            }
            "canonicalizehostname" => current.directives.push(Directive::Canonicalize(value)),
            other => note(import, format!("{other} (not applied)")),
        }
    }
    blocks.push(current);
}

/// OpenSSH's pattern-list matching: some pattern matches `name` and no `!pattern` does (case-sensitive, `*` `?`).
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
            (Some(a), Some(b)) if a == b => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

/// Whether a block applies to `alias` whose host name so far is `host`: Ok(true/false), or Err(criterion) when it
/// depends on a Match criterion this import can't evaluate.
fn applies(conds: &[Cond], alias: &str, host: &str) -> Result<bool, String> {
    let mut unknown = None;
    for c in conds {
        match c {
            Cond::Host(p) => {
                if !host_matches(p, alias) {
                    return Ok(false);
                }
            }
            Cond::Match(crits) => {
                // A `final` block is evaluated in OpenSSH's second pass, against values this pass doesn't have yet
                // (for example the HostName set further down): none of its criteria can be judged here.
                if crits
                    .iter()
                    .any(|c| matches!(&c.kind, Crit::Unknown(w) if w == "final"))
                {
                    return Err("final".into());
                }
                for cr in crits {
                    let r = match &cr.kind {
                        Crit::All => Some(true),
                        Crit::Host(p) => Some(host_matches(p, host)),
                        Crit::OriginalHost(p) => Some(host_matches(p, alias)),
                        Crit::Unknown(name) => {
                            unknown.get_or_insert_with(|| name.clone());
                            None
                        }
                    };
                    if r.is_some_and(|r| r == cr.negate) {
                        return Ok(false);
                    }
                }
            }
        }
    }
    match unknown {
        Some(name) => Err(name),
        None => Ok(true),
    }
}

/// `%h` and `%%` in a HostName, as OpenSSH expands them; any other token can't be resolved here.
fn expand_host_name(v: &str, alias: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('h') => out.push_str(alias),
            Some('%') => out.push('%'),
            other => {
                return Err(format!(
                    "HostName uses %{} , which MyXterm doesn't expand",
                    other.map(String::from).unwrap_or_default()
                ));
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Resolved {
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_file: Option<String>,
    certificate_file: Option<String>,
    route: Option<Route>,
    jump_none: bool,
    canonicalize: bool,
}

/// Resolves `alias` over `blocks` as OpenSSH does (first value obtained wins). Err: why it can't be known here.
fn resolve(blocks: &[Block], alias: &str) -> Result<Resolved, String> {
    let mut r = Resolved::default();
    let mut route_from_wildcard = false;
    for b in blocks {
        let host = r.host_name.clone().unwrap_or_else(|| alias.to_string());
        match applies(&b.conds, alias, &host) {
            Ok(false) => continue,
            Err(criterion) => {
                // A Match block we can't evaluate: harmless only if everything it could set is already decided.
                let open = b.directives.iter().any(|d| match d {
                    Directive::HostName(_) => r.host_name.is_none(),
                    Directive::Port(_) => r.port.is_none(),
                    Directive::Jump(_) | Directive::JumpNone => r.route.is_none() && !r.jump_none,
                    Directive::Command(_) | Directive::CommandNone => r.route.is_none(),
                    Directive::Canonicalize(_) => true,
                    _ => false,
                } && d.sets_route_or_target());
                if open {
                    return Err(format!(
                        "a `Match {criterion}` block, which MyXterm can't evaluate, may set its jump host or address"
                    ));
                }
                continue;
            }
            Ok(true) => {}
        }
        let wildcard = b.conds.is_empty()
            || b.conds.iter().any(|c| match c {
                Cond::Host(p) => p.iter().any(|p| p.contains(['*', '?', '!'])),
                Cond::Match(_) => true,
            });
        for d in &b.directives {
            match d {
                Directive::HostName(v) if r.host_name.is_none() => {
                    r.host_name = Some(expand_host_name(v, alias)?);
                }
                Directive::User(v) if r.user.is_none() => r.user = Some(v.clone()),
                Directive::Port(v) if r.port.is_none() => match v.parse::<u16>() {
                    Ok(p) if p > 0 => r.port = Some(p),
                    _ => return Err(format!("Port {v:?} is not a TCP port")),
                },
                Directive::IdentityFile(v) if r.identity_file.is_none() => {
                    r.identity_file = Some(v.clone());
                }
                Directive::CertificateFile(v) if r.certificate_file.is_none() => {
                    r.certificate_file = Some(v.clone());
                }
                // `ProxyJump none` only stops later ProxyJump values; a later ProxyCommand still applies (OpenSSH).
                Directive::JumpNone if r.route.is_none() => r.jump_none = true,
                Directive::Jump(j) if r.route.is_none() && !r.jump_none => {
                    r.route = Some(Route::Jump(j.clone()));
                    route_from_wildcard |= wildcard;
                }
                Directive::Command(c) if r.route.is_none() => {
                    r.route = Some(Route::Command(c.clone()));
                    route_from_wildcard |= wildcard;
                }
                Directive::CommandNone if r.route.is_none() => r.route = Some(Route::Direct),
                Directive::Canonicalize(v) => {
                    r.canonicalize |= matches!(v.to_ascii_lowercase().as_str(), "yes" | "always");
                }
                _ => {}
            }
        }
    }
    // With CanonicalizeHostname, OpenSSH reads the file again under the canonical name (needs DNS): any block that
    // sets a route might then apply. Only a route the host already got from a block of its own is certain.
    let any_route = blocks.iter().any(|b| {
        b.directives
            .iter()
            .any(|d| matches!(d, Directive::Jump(_) | Directive::Command(_)))
    });
    if r.canonicalize && any_route && (r.route.is_none() || route_from_wildcard) {
        return Err("CanonicalizeHostname is on and other blocks set jump hosts".into());
    }
    Ok(r)
}

/// A ProxyCommand line as an argv list, without a shell: words split on ASCII whitespace, `'…'` and `"…"` quote a
/// word. Anything a shell would interpret (pipes, `;`, `&`, redirections, `$`, backquotes, globs, `~`, `#`) is refused,
/// and so is a backslash outside Windows (where it is a path separator), as is a token other than `%h %p %r %%` (see
/// [`crate::validate_proxy_command`]).
pub(crate) fn proxy_argv(line: &str) -> Result<Vec<String>, String> {
    let backslash_ok = cfg!(windows);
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
                        Some('$' | '`') if c == '"' => {
                            return Err("shell expansion inside quotes".into());
                        }
                        Some('\\') if c == '"' && !backslash_ok => {
                            return Err("a backslash escape needs a shell".into());
                        }
                        Some(x) => word.push(x),
                        None => return Err("an unclosed quote".into()),
                    }
                }
            }
            '\\' if backslash_ok => {
                word.push(c);
                in_word = true;
            }
            '|' | ';' | '&' | '<' | '>' | '$' | '`' | '\\' | '(' | ')' | '*' | '?' | '[' | ']'
            | '{' | '}' | '~' | '#' => {
                return Err(format!("`{c}` needs a shell, and MyXterm never runs one"));
            }
            c if c.is_ascii_whitespace() => {
                if in_word {
                    argv.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c if c.is_whitespace() || c.is_control() => {
                return Err("an unusual space or control character".into());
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
    let mut seen = std::collections::HashSet::new();
    for b in blocks {
        // Destinations come from top-level `Host` lines only (a Host nested under an Include inside another Host
        // block applies only when that one matches too, so it is not a name you can connect to on its own).
        let [Cond::Host(patterns)] = b.conds.as_slice() else {
            continue;
        };
        for pat in patterns {
            if pat.is_empty() || pat.contains(['*', '?', '!', ',', '"', '%']) {
                continue; // a default for many hosts (or not a name), not a destination
            }
            if !seen.insert(pat.clone()) {
                continue;
            }
            let fail = |import: &mut Import, why: String| {
                import.not_imported.push((pat.clone(), why));
            };
            let r = match resolve(blocks, pat) {
                Ok(r) => r,
                Err(why) => {
                    fail(import, why);
                    continue;
                }
            };
            let mut entry = Entry {
                id: format!("sshcfg:{pat}"),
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
            entry.ssh.certificate_file = r.certificate_file;
            match r.route {
                None | Some(Route::Direct) => {}
                Some(Route::Jump(j)) => entry.jump = Some(j),
                Some(Route::Command(line)) => match proxy_argv(&line) {
                    Ok(argv) => entry.ssh.proxy_command = argv,
                    Err(why) => {
                        // Never import it without its proxy: connecting directly would go around the jump host.
                        fail(
                            import,
                            format!("its ProxyCommand can't run without a shell ({why})"),
                        );
                        continue;
                    }
                },
            }
            import.entries.push(entry);
        }
    }
}

/// One line for the user about hosts left out (None when there are none).
impl Import {
    pub fn not_imported_summary(&self) -> Option<String> {
        let n = self.not_imported.len();
        if n == 0 {
            return None;
        }
        let names: Vec<&str> = self
            .not_imported
            .iter()
            .take(3)
            .map(|(h, _)| h.as_str())
            .collect();
        let more = if n > 3 {
            format!(" and {} more", n - 3)
        } else {
            String::new()
        };
        let (first, why) = &self.not_imported[0];
        Some(format!(
            "{n} host{} from ~/.ssh/config not imported, so none of them connects around its jump host: {}{more} ({first}: {why}).",
            if n == 1 { "" } else { "s" },
            names.join(", "),
        ))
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
    CertificateFile ~/.ssh/fw-cert.pub
Host lab-*
    User lab
    CertificateFile ~/.ssh/%r-cert.pub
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
        assert_eq!(
            fw.ssh.certificate_file.as_deref(),
            Some("~/.ssh/fw-cert.pub")
        );
        assert_eq!(imp.entries[2].ssh.certificate_file, None);
        assert!(
            imp.unsupported
                .iter()
                .any(|u| u.starts_with("certificatefile"))
        );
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
        let left_out: Vec<&str> = imp.not_imported.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(left_out, ["piped", "odd"]);
        assert!(imp.not_imported_summary().unwrap().starts_with("2 hosts"));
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
        // Case-sensitive, as OpenSSH matches.
        assert!(!host_matches(&["*.LAB".into()], "db.lab"));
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
            "~/bin/p %h",
            "a 'open",
            "a \"$x\"",
            "-oX=y",
            "",
        ] {
            assert!(proxy_argv(bad).is_err(), "{bad}");
        }
        // A backslash is a shell escape on Unix, a path separator on Windows (Windows OpenSSH takes it literally).
        assert_eq!(proxy_argv(r"a \x").is_err(), !cfg!(windows));
        if cfg!(windows) {
            assert_eq!(
                proxy_argv(r"C:\Windows\System32\OpenSSH\ssh.exe -W %h:%p bastion").unwrap(),
                [
                    r"C:\Windows\System32\OpenSSH\ssh.exe",
                    "-W",
                    "%h:%p",
                    "bastion"
                ]
            );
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

    fn resolve_one(cfg: &str, name: &str) -> Result<Entry, String> {
        let mut imp = Import::default();
        parse(cfg, Path::new("/home/test"), 0, &mut imp);
        if let Some((_, why)) = imp.not_imported.iter().find(|(h, _)| h == name) {
            return Err(why.clone());
        }
        imp.entries
            .into_iter()
            .find(|e| e.name == name)
            .ok_or_else(|| "missing".into())
    }

    #[test]
    fn directives_before_the_first_host_apply_to_every_host() {
        // Fable B1: a global ProxyJump must not be dropped.
        let e = resolve_one(
            "ProxyJump bastion\nUser glob\nHost web1\n  HostName 10.0.0.1\n",
            "web1",
        )
        .unwrap();
        assert_eq!(
            (e.jump.as_deref(), e.user.as_deref()),
            (Some("bastion"), Some("glob"))
        );
    }

    #[test]
    fn proxy_jump_none_does_not_cancel_a_later_proxy_command() {
        // Fable B2, as `ssh -G` resolves it.
        let cfg =
            "Host x\n  ProxyJump none\nHost *\n  ProxyCommand /usr/bin/nc -X 5 -x p:1 %h %p\n";
        let e = resolve_one(cfg, "x").unwrap();
        assert_eq!(
            e.ssh.proxy_command,
            ["/usr/bin/nc", "-X", "5", "-x", "p:1", "%h", "%p"]
        );
        let cfg = "Host x\n  ProxyCommand none\nHost *\n  ProxyJump bastion\n";
        assert_eq!(resolve_one(cfg, "x").unwrap().jump, None);
    }

    #[test]
    fn match_blocks_are_applied_or_the_host_is_left_out() {
        // Fable B3.
        let jump = |cfg: &str| resolve_one(cfg, "web1").map(|e| e.jump);
        let base = "Host web1\n  HostName 10.0.0.5\n";
        for m in [
            "Match all",
            "Match originalhost web1",
            "Match host 10.0.0.*",
        ] {
            assert_eq!(
                jump(&format!("{base}{m}\n  ProxyJump bastion\n")),
                Ok(Some("bastion".into())),
                "{m}"
            );
        }
        assert_eq!(
            jump(&format!("{base}Match host 10.9.*\n  ProxyJump bastion\n")),
            Ok(None)
        );
        assert_eq!(
            jump(&format!(
                "{base}Match !originalhost web1\n  ProxyJump bastion\n"
            )),
            Ok(None)
        );
        let why = jump(&format!("{base}Match exec \"true\"\n  ProxyJump bastion\n")).unwrap_err();
        assert!(why.contains("Match exec"), "{why}");
        // Fable round 2 (R2-1): `final` blocks apply in a second pass; never guessed.
        let cfg = "Match final all\n  ProxyCommand none\nHost *\n  ProxyJump bastion\nHost web1\n  User u\n";
        assert!(jump(cfg).unwrap_err().contains("Match final"));
        let cfg =
            "Match final host 10.0.0.*\n  ProxyJump bastion\nHost web1\n  HostName 10.0.0.1\n";
        assert!(jump(cfg).unwrap_err().contains("Match final"));
        // An unknown Match that can only set what is already decided changes nothing.
        let cfg = "Host web1\n  ProxyJump j\nMatch user root\n  ProxyJump other\n  User x\n";
        assert_eq!(jump(cfg), Ok(Some("j".into())));
    }

    #[test]
    fn an_include_inside_a_host_block_belongs_to_that_block() {
        // Fable B4.
        let dir = std::env::temp_dir().join(format!("myxterm-sshcfg-b4-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".ssh")).expect("mkdir");
        std::fs::write(dir.join(".ssh/common.inc"), "ProxyJump incbastion\n").expect("write");
        std::fs::write(dir.join(".ssh/h.inc"), "Host *\n  ProxyJump none\n").expect("write");
        let cfg = "Host a\n  Include common.inc\nHost c\n  Include h.inc\nHost b\n  HostName 1.1.1.1\nHost *\n  ProxyJump bastion\n";
        let mut imp = Import::default();
        parse(cfg, &dir, 0, &mut imp);
        let get = |n: &str| imp.entries.iter().find(|e| e.name == n).expect(n);
        assert_eq!(get("a").jump.as_deref(), Some("incbastion"));
        assert_eq!(get("b").jump.as_deref(), Some("bastion"));
        assert_eq!(get("c").jump, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn comments_ports_and_tokens_as_openssh_reads_them() {
        // Fable M3 / L1.
        let cfg = "Host x # comment\n  ProxyJump bastion # trailing\n  Port 2222 # p\nHost badport\n  Port 22x\nHost h\n  HostName %h.example.com\n";
        let mut imp = Import::default();
        parse(cfg, Path::new("/home/test"), 0, &mut imp);
        let names: Vec<&str> = imp.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["x", "h"]);
        assert_eq!(
            (imp.entries[0].jump.as_deref(), imp.entries[0].port),
            (Some("bastion"), Some(2222))
        );
        assert_eq!(imp.entries[1].host, "h.example.com");
        assert_eq!(imp.not_imported[0].0, "badport");
        let why = resolve_one("Host h\n  HostName %l.x\n", "h").unwrap_err();
        assert!(why.contains("%l"), "{why}");
    }

    #[test]
    fn canonicalization_with_wildcard_jumps_is_not_guessed() {
        let cfg = "CanonicalizeHostname yes\nHost db\n  User u\nHost *.corp.example\n  ProxyJump bastion\n";
        assert!(
            resolve_one(cfg, "db")
                .unwrap_err()
                .contains("CanonicalizeHostname")
        );
        assert!(resolve_one("CanonicalizeHostname yes\nHost db\n  User u\n", "db").is_ok());
        // A concrete block for the canonical name could apply too (Fable round 2).
        let cfg = "CanonicalizeHostname yes\nHost db\n  User u\nHost db.corp.example\n  ProxyJump bastion\n";
        assert!(resolve_one(cfg, "db").is_err());
        let cfg = "CanonicalizeHostname yes\nHost db\n  ProxyJump own\nHost db.corp.example\n  ProxyJump bastion\n";
        assert_eq!(resolve_one(cfg, "db").unwrap().jump.as_deref(), Some("own"));
    }
}
