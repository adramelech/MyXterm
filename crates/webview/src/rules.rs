//! What Windows' engine is started with and how its words are read, as plain functions tested on every OS (the engine
//! itself is in `win.rs`).

use crate::Accepted;
use crate::policy::Origin;

/// Our only arguments for the engine: HTTP sign-ins with a password only. Don't count on it for the Windows account. In
/// the spike an ordinary profile sent NTLM and Negotiate by itself even with this argument, and a private one sent
/// nothing even without it. What keeps the account here is the private profile alone (`tests/windows_rules.rs`).
pub const ARGUMENTS: &str = "--auth-schemes=basic,digest";

/// The ports of the page's hosts whose certificate the store was asked about since the engine last forgot its answers.
///
/// The engine remembers "always allow" for a host and a certificate, whatever the port. MyXterm pins host **and** port,
/// so the top level may only move to another port of such a host after the engine has forgotten.
#[derive(Debug, Default)]
pub struct Judged {
    places: Vec<(String, u16)>,
}

impl Judged {
    pub fn allowed(&mut self, host: &str, port: u16) {
        if !self.places.iter().any(|(h, p)| h == host && *p == port) {
            self.places.push((host.to_string(), port));
        }
    }

    /// Whether the engine has to forget its answers before the page may go to `to`.
    pub fn must_forget(&self, to: &Origin) -> bool {
        let mut same_host = self.places.iter().filter(|(h, _)| *h == to.host).peekable();
        to.https && same_host.peek().is_some() && !same_host.any(|(_, p)| *p == to.port)
    }

    pub fn forget(&mut self) {
        self.places.clear();
    }

    /// How the certificate of a committed page was accepted; `None` for one that nobody here judged.
    pub fn how(&self, page: &Origin) -> Option<Accepted> {
        let mut same_host = self
            .places
            .iter()
            .filter(|(h, _)| *h == page.host)
            .peekable();
        if !page.https {
            None
        } else if same_host.peek().is_none() {
            Some(Accepted::System)
        } else {
            same_host
                .any(|(_, p)| *p == page.port)
                .then_some(Accepted::Pinned)
        }
    }
}

/// The place a certificate is asked about for; a WebSocket has its page's rules.
pub fn asked_for(url: &str) -> Option<Origin> {
    match url.split_at_checked(6) {
        Some((s, rest)) if s.eq_ignore_ascii_case("wss://") => {
            Origin::of(&format!("https://{rest}"))
        }
        _ => Origin::of(url),
    }
}

/// The certificate's own bytes; `None` when it isn't exactly one certificate.
pub fn der(pem: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let inside = (pem.trim())
        .strip_prefix("-----BEGIN CERTIFICATE-----")?
        .strip_suffix("-----END CERTIFICATE-----")?;
    let text: String = inside.split_ascii_whitespace().collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(text)
        .ok()?;
    (!der.is_empty()).then_some(der)
}

/// The server's name for what it protects, from `WWW-Authenticate: Basic realm="…"`.
pub fn realm(challenge: &str) -> String {
    let lower = challenge.to_ascii_lowercase();
    let Some(at) = lower.find("realm=") else {
        return String::new();
    };
    let value = &challenge[at + "realm=".len()..];
    let Some(quoted) = value.strip_prefix('"') else {
        return value.split([',', ' ']).next().unwrap_or("").to_string();
    };
    let mut out = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

/// What went wrong on Windows. The engine gives a number only; the tab has the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    OtherName,
    Expired,
    Revoked,
    Untrusted,
    /// The certificate itself can't be read.
    Unreadable,
    WantsClientCertificate,
    WantsSignIn,
    WantsProxySignIn,
    Unreachable,
    Timeout,
    NotAWebServer,
    Closed,
    NoNetwork,
    Refused,
    NoSuchName,
    Circle,
    /// The page sends a form to another port of the device, whose certificate has to be judged first; what a form
    /// carries can't be sent twice.
    FormToAnotherPort,
    Other,
}

/// The domain of [`crate::LoadError`]s whose code is `COREWEBVIEW2_WEB_ERROR_STATUS` or one of ours below zero.
pub const WINDOWS: &str = "WebView2";
pub const FORM_TO_ANOTHER_PORT: i64 = -1;
pub const UNREADABLE: i64 = -2;

impl Why {
    pub fn of(code: i64) -> Why {
        match code {
            FORM_TO_ANOTHER_PORT => Why::FormToAnotherPort,
            UNREADABLE => Why::Unreadable,
            1 => Why::OtherName,
            2 => Why::Expired,
            3 => Why::WantsClientCertificate,
            4 => Why::Revoked,
            5 => Why::Untrusted,
            6 => Why::Unreachable,
            7 => Why::Timeout,
            8 => Why::NotAWebServer,
            9 | 10 => Why::Closed,
            11 => Why::NoNetwork,
            12 => Why::Refused,
            13 => Why::NoSuchName,
            15 => Why::Circle,
            17 => Why::WantsSignIn,
            18 => Why::WantsProxySignIn,
            _ => Why::Other,
        }
    }
}

/// The last part of a path as Windows or an address writes it.
pub fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

/// The first argument an administrator's policy adds that MyXterm doesn't load pages with. Arguments can switch off
/// certificate errors or open the page to other programs, so only these few pass: how to reach the network, drawing
/// without the graphics card, and the language.
pub fn foreign_argument(arguments: &str) -> Option<&str> {
    const FINE: [&str; 7] = [
        "--proxy-server",
        "--proxy-bypass-list",
        "--proxy-pac-url",
        "--proxy-auto-detect",
        "--no-proxy-server",
        "--disable-gpu",
        "--lang",
    ];
    arguments
        .split_ascii_whitespace()
        .find(|a| !FINE.contains(&a.split('=').next().unwrap_or(a)))
}

/// A file field that was pressed: the engine's number for it, and whether it takes several files.
pub fn file_field(json: &str) -> Option<(i64, bool)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let field = v.get("backendNodeId")?.as_i64()?;
    Some((field, v.get("mode")?.as_str()? == "selectMultiple"))
}

/// The answer to [`file_field`]; `None` for no files, or a name that JSON can't carry.
pub fn chosen_files(field: i64, files: &[std::path::PathBuf]) -> Option<String> {
    let names: Option<Vec<&str>> = files.iter().map(|f| f.to_str()).collect();
    let names = names.filter(|n| !n.is_empty())?;
    Some(serde_json::json!({ "files": names, "backendNodeId": field }).to_string())
}

/// Names of the environment the engine would follow: other arguments, another folder, and a file for the keys of every
/// encrypted connection.
pub fn steers_the_engine(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.starts_with("WEBVIEW2_") || n.starts_with("COREWEBVIEW2_") || n == "SSLKEYLOGFILE"
}

/// Items of the engine's own menu that stay: the clipboard and undoing, as on macOS.
pub fn menu_keeps(name: &str) -> bool {
    matches!(
        name,
        "cut"
            | "copy"
            | "paste"
            | "pasteAndMatchStyle"
            | "selectAll"
            | "undo"
            | "redo"
            | "copyImage"
            | "copyLinkLocation"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str) -> Origin {
        Origin::of(url).expect(url)
    }

    /// Two devices behind one address: the second one's port may not be entered with the first one's certificate.
    #[test]
    fn a_certificate_counts_for_its_port_alone() {
        let mut j = Judged::default();
        let (a, b) = (at("https://fw:8443/"), at("https://fw:8444/x"));
        assert!(!j.must_forget(&a) && !j.must_forget(&b));
        assert_eq!(j.how(&a), Some(Accepted::System));
        j.allowed("fw", 8443);
        assert!(!j.must_forget(&a));
        assert!(j.must_forget(&b));
        assert_eq!(j.how(&a), Some(Accepted::Pinned));
        assert_eq!(j.how(&b), None, "nobody judged it: never called trusted");
        assert!(!j.must_forget(&at("https://other/")));
        assert!(!j.must_forget(&at("http://fw/")));
        assert_eq!(j.how(&at("http://fw/")), None);
        j.forget();
        assert!(!j.must_forget(&b));
        j.allowed("fw", 8444);
        assert!(j.must_forget(&a), "and back again");
    }

    #[test]
    fn a_websocket_is_asked_about_like_its_page() {
        assert_eq!(
            asked_for("wss://fw:8443/console"),
            Origin::of("https://fw:8443/")
        );
        assert_eq!(asked_for("https://fw/"), Origin::of("https://fw/"));
        assert_eq!(asked_for("é"), None);
        assert_eq!(asked_for("ftp://fw/"), None);
    }

    #[test]
    fn only_one_whole_certificate_is_read() {
        let pem = |s: &str| {
            format!("-----BEGIN CERTIFICATE-----\r\n{s}\r\n-----END CERTIFICATE-----\r\n")
        };
        assert_eq!(der(&pem("AQID\r\nBA==")), Some(vec![1, 2, 3, 4]));
        assert_eq!(der(&pem("")), None);
        assert_eq!(der("AQID"), None);
        assert_eq!(der(&format!("{}{}", pem("AQID"), pem("BA=="))), None);
    }

    #[test]
    fn realms_and_file_names() {
        assert_eq!(
            realm(r#"Basic realm="Switch \"7\", rack 2", charset="UTF-8""#),
            r#"Switch "7", rack 2"#
        );
        assert_eq!(realm("Digest qop=auth, Realm=lab, nonce=1"), "lab");
        assert_eq!(realm("Basic"), "");
        assert_eq!(file_name(r"C:\Users\a\Downloads\config.xml"), "config.xml");
        assert_eq!(file_name("https://fw/a/b.bin"), "b.bin");
    }

    #[test]
    fn files_by_the_fields_number() {
        let pressed = r#"{"frameId":"A","mode":"selectMultiple","backendNodeId":12}"#;
        assert_eq!(file_field(pressed), Some((12, true)));
        assert_eq!(
            file_field(r#"{"mode":"selectSingle","backendNodeId":3}"#),
            Some((3, false))
        );
        assert_eq!(
            file_field(r#"{"mode":"selectSingle"}"#),
            None,
            "a picker without a field"
        );
        assert_eq!(file_field("{"), None);
        assert_eq!(chosen_files(3, &[]), None);
        let answer = chosen_files(3, &[r#"C:\a "b"\ü.bin"#.into()]).unwrap();
        let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["backendNodeId"], 3);
        assert_eq!(answer["files"], serde_json::json!([r#"C:\a "b"\ü.bin"#]));
    }

    #[test]
    fn a_policy_adds_only_what_changes_no_rule() {
        assert_eq!(foreign_argument(""), None);
        assert_eq!(
            foreign_argument("--proxy-server=proxy:8080  --disable-gpu --lang=de"),
            None
        );
        for bad in [
            "--ignore-certificate-errors",
            "--remote-debugging-port=9222",
            "--disable-gpu-sandbox",
            "--auth-server-allowlist=*",
        ] {
            assert_eq!(foreign_argument(&format!("--disable-gpu {bad}")), Some(bad));
        }
    }

    #[test]
    fn the_environment_steers_nothing() {
        for n in [
            "WebView2_ADDITIONAL_BROWSER_ARGUMENTS",
            "COREWEBVIEW2_X",
            "sslkeylogfile",
        ] {
            assert!(steers_the_engine(n), "{n}");
        }
        assert!(!steers_the_engine("PATH") && !steers_the_engine("MY_WEBVIEW2_X"));
        assert!(
            menu_keeps("copy")
                && !menu_keeps("saveAs")
                && !menu_keeps("print")
                && !menu_keeps("inspectElement")
        );
    }
}
