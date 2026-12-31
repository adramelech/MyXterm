//! What the source of the Windows engine may and may not contain, checked on every system: the engine's own tests run
//! on Windows only.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The code without its comments.
fn code(path: &Path) -> String {
    let text = std::fs::read_to_string(path).expect("read");
    text.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn win() -> String {
    code(&root().join("crates/webview/src/win.rs"))
}

/// Every call of `name`, with the first 60 characters after the bracket.
fn calls(text: &str, name: &str) -> Vec<String> {
    (text.match_indices(&format!("{name}(")))
        .map(|(at, m)| {
            let rest = text[at + m.len()..].trim_start();
            rest.chars().take(60).collect()
        })
        .collect()
}

/// An ordinary profile sends the Windows account to servers and keeps what a page stores. Every way the engine has of
/// making a page is counted, so that a second one can't be added beside the private one.
#[test]
fn a_page_is_only_ever_made_in_a_private_profile() {
    let w = win();
    let private = calls(&w, "SetIsInPrivateModeEnabled");
    assert_eq!(private.len(), 1);
    assert!(private[0].starts_with("true)"), "{private:?}");
    assert_eq!(calls(&w, "CreateCoreWebView2ControllerOptions").len(), 1);
    for (name, times) in [
        ("CreateCoreWebView2CompositionControllerWithOptions", 1),
        ("CreateCoreWebView2CompositionController", 0),
        ("CreateCoreWebView2ControllerWithOptions", 0),
        ("CreateCoreWebView2Controller", 0),
        ("CreateCoreWebView2EnvironmentWithOptions", 1),
        ("CreateCoreWebView2Environment", 0),
    ] {
        assert_eq!(calls(&w, name).len(), times, "{name}");
    }
    // In this order, in one function: the options that are checked are the options that are used.
    let make = &w[w.find("fn connect(").expect("connect")..];
    let make = &make[..make.find("\n    }\n").expect("its end")];
    let at = |s: &str| make.find(s).unwrap_or_else(|| panic!("{s}"));
    assert!(at("SetIsInPrivateModeEnabled(true)") < at("o.IsInPrivateModeEnabled(b)"));
    assert!(at("o.IsInPrivateModeEnabled(b)") < at("WithOptions(window, &options"));
    // And each start brings a folder of its own.
    assert_eq!(calls(&w, "Folder::new").len(), 1);
}

#[test]
fn only_this_file_knows_the_engine() {
    fn look(dir: &Path, found: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).expect("folder").flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_none_or(|n| n != "target") {
                    look(&p, found);
                }
            } else if p.extension().is_some_and(|x| x == "rs")
                && code(&p).contains("webview2_com::")
            {
                found.push(p.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
    }
    let mut found = Vec::new();
    look(&root().join("crates"), &mut found);
    look(&root().join("apps"), &mut found);
    found.retain(|f| f != "windows_rules.rs");
    assert_eq!(found, ["win.rs"]);
}

/// No way for a page to reach MyXterm, and none for MyXterm to run code in a page (tab review W9).
#[test]
fn there_is_no_bridge_to_a_page() {
    let w = win();
    for never in [
        "ExecuteScript",
        "AddScriptToExecuteOnDocumentCreated",
        "AddHostObjectToScript",
        "PostWebMessage",
        "PostSharedBufferToScript",
        "add_WebMessageReceived",
        "SetVirtualHostNameToFolderMapping",
        "remote-debugging",
        "OpenDevToolsWindow",
        "ShellExecute",
    ] {
        assert!(!w.contains(never), "{never}");
    }
    for off in [
        "SetIsWebMessageEnabled",
        "SetAreHostObjectsAllowed",
        "SetAreDevToolsEnabled",
        "SetAllowExternalDrop",
        "SetIsReputationCheckingRequired",
        "SetIsPasswordAutosaveEnabled",
        "SetIsGeneralAutofillEnabled",
        "SetSavesInProfile",
    ] {
        let c = calls(&w, off);
        assert!(
            !c.is_empty() && c.iter().all(|c| c.starts_with("false)")),
            "{off}: {c:?}"
        );
    }
    // The debugging interface serves the file fields alone.
    let methods: Vec<&str> = (w.split('"'))
        .filter(|s| {
            ["Page.", "DOM.", "Runtime.", "Network.", "Fetch."]
                .iter()
                .any(|d| s.starts_with(d))
        })
        .collect();
    assert_eq!(
        methods,
        [
            "Page.fileChooserOpened",
            "Page.enable",
            "Page.setInterceptFileChooserDialog",
            "DOM.setFileInputFiles"
        ]
    );
}

/// A bad certificate is refused before anything looks at it, and there is one place that allows one.
#[test]
fn a_certificate_is_allowed_in_one_place() {
    let w = win();
    assert_eq!(w.matches("ERROR_ACTION_ALWAYS_ALLOW").count(), 1);
    assert_eq!(w.matches("ERROR_ACTION_DEFAULT").count(), 0);
    let f = &w[w.find("add_ServerCertificateErrorDetected").expect("event")..];
    assert!(f.find("ERROR_ACTION_CANCEL").unwrap() < f.find("me.certificate(").unwrap());
}
