//! The system proxy for an update request (UPDATE_SYSTEM.md: "uses the system proxy; never routes through a session
//! tunnel, SOCKS forward or jump host; never shows a proxy-auth prompt"). Read only when a check runs, never at start.
//!
//! Sources, first match wins: `HTTPS_PROXY` / `https_proxy` / `ALL_PROXY` (with `NO_PROXY`), then the OS setting:
//! macOS `scutil --proxy` (HTTPS proxy), Windows the per-user Internet Settings (`ProxyEnable`, `ProxyServer`,
//! `ProxyOverride`, `AutoConfigURL`). Only plain `http://host:port` proxies (HTTP CONNECT) are used. A proxy setting
//! that can't be honoured (SOCKS, an `https://` proxy, credentials in the URL, a PAC script) is [`ProxyChoice::
//! Unsupported`]: the check fails with that reason and **never falls back to a direct connection**. A proxy that
//! asks for a sign-in is reported as such, never prompted for. Windows' "Automatically detect settings" (WPAD) is
//! not evaluated.

/// An HTTP CONNECT proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
}

/// What a request does about proxies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyChoice {
    Direct,
    Http(Proxy),
    /// A proxy is configured that this client can't use: fail, never connect directly.
    Unsupported(String),
}

/// `http://host:port`, `host:port` or `http://host` (port 80). Anything else is an error naming what is unsupported.
pub fn parse_proxy(s: &str) -> Result<Proxy, String> {
    let s = s.trim();
    if s.contains('@') {
        return Err("a proxy with a user name or password".into());
    }
    if s.is_empty() || s.contains(char::is_whitespace) {
        return Err(format!("the proxy setting {s:?}"));
    }
    let rest = match s.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some((scheme, _)) => return Err(format!("a {scheme}:// proxy")),
        None => s,
    };
    let bad = || format!("the proxy address {s:?}");
    let authority = rest.split('/').next().ok_or_else(bad)?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') || h.starts_with('[') => {
            (h, p.parse::<u16>().map_err(|_| bad())?)
        }
        _ => (authority, 80),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() || port == 0 {
        return Err(bad());
    }
    Ok(Proxy {
        host: host.to_ascii_lowercase(),
        port,
    })
}

fn choice(setting: &str) -> ProxyChoice {
    match parse_proxy(setting) {
        Ok(p) => ProxyChoice::Http(p),
        Err(what) => ProxyChoice::Unsupported(what),
    }
}

/// Whether `host` is excluded by a `NO_PROXY`-style list (comma or semicolon separated; `*` = everything;
/// `.example.com` and `example.com` both match sub-domains; Windows `<local>` = names without a dot).
pub fn bypassed(host: &str, no_proxy: &str) -> bool {
    let host = host.to_ascii_lowercase();
    no_proxy
        .split([',', ';'])
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .any(|e| {
            if e == "*" {
                return true;
            }
            if e == "<local>" {
                return !host.contains('.');
            }
            let e = e.trim_start_matches("*.").trim_start_matches('.');
            host == e || host.ends_with(&format!(".{e}"))
        })
}

/// Picks the proxy from environment values (pure, for tests): `(https_proxy, all_proxy, no_proxy)`.
pub fn from_env_values(
    https: Option<&str>,
    all: Option<&str>,
    no_proxy: Option<&str>,
    host: &str,
) -> ProxyChoice {
    if no_proxy.is_some_and(|n| bypassed(host, n)) {
        return ProxyChoice::Direct;
    }
    https.or(all).map_or(ProxyChoice::Direct, choice)
}

/// macOS: parses `scutil --proxy` output.
pub fn from_scutil(text: &str, host: &str) -> ProxyChoice {
    let get = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == key).then(|| v.trim().to_string())
        })
    };
    let on = |key: &str| get(key).as_deref() == Some("1");
    if on("ProxyAutoConfigEnable") || on("ProxyAutoDiscoveryEnable") {
        return ProxyChoice::Unsupported("automatic proxy configuration (PAC / WPAD)".into());
    }
    if !on("HTTPSEnable") {
        if on("SOCKSEnable") {
            return ProxyChoice::Unsupported("a SOCKS proxy".into());
        }
        return ProxyChoice::Direct;
    }
    // ExceptionsList is an array; its items are lines like "0 : *.local".
    let mut in_exceptions = false;
    let mut exceptions = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with("ExceptionsList") {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if t == "}" {
                in_exceptions = false;
            } else if let Some((_, v)) = t.split_once(':') {
                exceptions.push(v.trim().to_string());
            }
        }
    }
    if bypassed(host, &exceptions.join(",")) {
        return ProxyChoice::Direct;
    }
    match (get("HTTPSProxy"), get("HTTPSPort")) {
        (Some(h), Some(p)) => choice(&format!("{h}:{p}")),
        _ => ProxyChoice::Unsupported("an incomplete HTTPS proxy setting".into()),
    }
}

/// Windows: `ProxyServer` is `host:port` or `http=h:p;https=h:p;socks=…`; `AutoConfigURL` is a PAC script.
pub fn from_windows_values(
    enabled: bool,
    server: &str,
    overrides: &str,
    pac: &str,
    host: &str,
) -> ProxyChoice {
    if !pac.trim().is_empty() {
        return ProxyChoice::Unsupported("a proxy auto-configuration script (PAC)".into());
    }
    if !enabled || bypassed(host, overrides) {
        return ProxyChoice::Direct;
    }
    if server.contains('=') {
        let part = |name: &str| {
            server.split(';').find_map(|part| {
                let (k, v) = part.split_once('=')?;
                k.trim().eq_ignore_ascii_case(name).then_some(v.trim())
            })
        };
        match (part("https"), part("socks")) {
            (Some(h), _) => choice(h),
            (None, Some(_)) => ProxyChoice::Unsupported("a SOCKS proxy".into()),
            (None, None) => ProxyChoice::Direct,
        }
    } else {
        choice(server)
    }
}

/// The proxy for `host` on this machine right now.
pub fn system(host: &str) -> ProxyChoice {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let https = var("HTTPS_PROXY").or_else(|| var("https_proxy"));
    let all = var("ALL_PROXY").or_else(|| var("all_proxy"));
    let no = var("NO_PROXY").or_else(|| var("no_proxy"));
    if https.is_some() || all.is_some() {
        return from_env_values(https.as_deref(), all.as_deref(), no.as_deref(), host);
    }
    os_proxy(host)
}

#[cfg(target_os = "macos")]
fn os_proxy(host: &str) -> ProxyChoice {
    use myxterm_spawn_lock::RunElsewhere as _;
    match std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output_elsewhere()
    {
        Ok(out) => from_scutil(&String::from_utf8_lossy(&out.stdout), host),
        Err(_) => ProxyChoice::Unsupported("the system proxy settings can't be read".into()),
    }
}

#[cfg(windows)]
fn os_proxy(host: &str) -> ProxyChoice {
    let Ok(key) = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
    else {
        return ProxyChoice::Direct; // no Internet Settings key at all: nothing configured
    };
    let enabled = key.get_u32("ProxyEnable").unwrap_or(0) != 0;
    let server = key.get_string("ProxyServer").unwrap_or_default();
    let overrides = key.get_string("ProxyOverride").unwrap_or_default();
    let pac = key.get_string("AutoConfigURL").unwrap_or_default();
    from_windows_values(enabled, &server, &overrides, &pac, host)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn os_proxy(_host: &str) -> ProxyChoice {
    ProxyChoice::Direct
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(h: &str, port: u16) -> ProxyChoice {
        ProxyChoice::Http(Proxy {
            host: h.into(),
            port,
        })
    }

    fn unsupported(c: &ProxyChoice) -> bool {
        matches!(c, ProxyChoice::Unsupported(_))
    }

    #[test]
    fn proxy_urls_parse_and_odd_ones_are_refused() {
        assert_eq!(choice("http://proxy.corp:3128"), p("proxy.corp", 3128));
        assert_eq!(choice("proxy.corp:8080/"), p("proxy.corp", 8080));
        assert_eq!(choice("http://proxy.corp"), p("proxy.corp", 80));
        assert_eq!(choice("http://[::1]:3128"), p("::1", 3128));
        for bad in [
            "socks5://p:1080",
            "socks5h://p:1080",
            "https://p:443",
            "http://u:pw@p:3128",
            "p:0",
            "p:x",
        ] {
            assert!(unsupported(&choice(bad)), "{bad}");
        }
    }

    /// M4: an unsupported proxy setting is never "no proxy".
    #[test]
    fn unsupported_proxy_settings_never_mean_a_direct_connection() {
        assert!(unsupported(&from_env_values(
            None,
            Some("socks5://127.0.0.1:9050"),
            None,
            "github.com"
        )));
        assert!(unsupported(&from_env_values(
            Some("https://p:443"),
            None,
            None,
            "github.com"
        )));
        assert!(unsupported(&from_env_values(
            Some("http://u:p@p:3128"),
            None,
            None,
            "github.com"
        )));
        assert_eq!(
            from_env_values(None, Some("socks5://p:1"), Some("github.com"), "github.com"),
            ProxyChoice::Direct,
            "NO_PROXY still bypasses"
        );
        let pac = "<dictionary> {\n  ProxyAutoConfigEnable : 1\n  ProxyAutoConfigURLString : http://wpad/x.pac\n}\n";
        assert!(unsupported(&from_scutil(pac, "github.com")));
        let socks =
            "<dictionary> {\n  SOCKSEnable : 1\n  SOCKSProxy : 127.0.0.1\n  SOCKSPort : 9050\n}\n";
        assert!(unsupported(&from_scutil(socks, "github.com")));
        assert!(unsupported(&from_windows_values(
            false,
            "",
            "",
            "http://wpad/proxy.pac",
            "github.com"
        )));
        assert!(unsupported(&from_windows_values(
            true,
            "socks=127.0.0.1:1080",
            "",
            "",
            "github.com"
        )));
        assert_eq!(
            from_scutil("<dictionary> {\n}\n", "github.com"),
            ProxyChoice::Direct
        );
    }

    #[test]
    fn no_proxy_lists_bypass_matching_hosts() {
        assert!(bypassed("github.com", "localhost, github.com"));
        assert!(bypassed("api.github.com", ".github.com"));
        assert!(bypassed("api.github.com", "*.github.com"));
        assert!(!bypassed("notgithub.com", "github.com"));
        assert!(bypassed("anything", "*"));
        assert!(bypassed("intranet", "<local>"));
        assert!(!bypassed("github.com", "<local>"));
        assert_eq!(
            from_env_values(
                Some("http://p:3128"),
                None,
                Some("github.com"),
                "github.com"
            ),
            ProxyChoice::Direct
        );
        assert_eq!(
            from_env_values(None, Some("http://p:3128"), None, "github.com"),
            p("p", 3128)
        );
    }

    #[test]
    fn macos_and_windows_settings_parse() {
        let scutil = "<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n    1 : 169.254/16\n  }\n  HTTPSEnable : 1\n  HTTPSPort : 8080\n  HTTPSProxy : proxy.corp\n}\n";
        assert_eq!(from_scutil(scutil, "github.com"), p("proxy.corp", 8080));
        assert_eq!(from_scutil(scutil, "printer.local"), ProxyChoice::Direct);
        assert_eq!(
            from_scutil(
                &scutil.replace("HTTPSEnable : 1", "HTTPSEnable : 0"),
                "github.com"
            ),
            ProxyChoice::Direct
        );
        assert_eq!(
            from_windows_values(true, "proxy.corp:8080", "<local>;*.corp", "", "github.com"),
            p("proxy.corp", 8080)
        );
        assert_eq!(
            from_windows_values(true, "http=a:80;https=b:8443", "", "", "github.com"),
            p("b", 8443)
        );
        assert_eq!(
            from_windows_values(true, "http=a:80", "", "", "github.com"),
            ProxyChoice::Direct
        );
        assert_eq!(
            from_windows_values(false, "p:1", "", "", "github.com"),
            ProxyChoice::Direct
        );
        assert_eq!(
            from_windows_values(true, "p:1", "*.github.com;github.com", "", "github.com"),
            ProxyChoice::Direct
        );
    }
}
