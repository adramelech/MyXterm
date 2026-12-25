//! SSH_CERTIFICATES_R1 M3: whether a host counts as known, may be pinned or how its trust is named is decided once, in
//! `HostKeyStatus` (exhaustive matches there). A caller that names a variant itself forgets the others.

use std::path::Path;

fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push((
                p.display().to_string(),
                std::fs::read_to_string(&p).unwrap(),
            ));
        }
    }
}

#[test]
fn nobody_decides_from_single_host_key_statuses() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in [
        "crates/sshterm/src",
        "crates/runon/src",
        "crates/agent-service/src",
        "apps/desktop/src",
    ] {
        sources(&root.join(dir), &mut files);
    }
    assert!(files.len() > 50);
    for (path, text) in files {
        let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
        for (i, line) in code.lines().enumerate() {
            // A method path (`HostKeyStatus::known_host`) is fine, a variant (`HostKeyStatus::Known`) isn't.
            let names_a_variant = line
                .split("HostKeyStatus::")
                .skip(1)
                .any(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()));
            assert!(
                !names_a_variant,
                "{path}:{}: ask HostKeyStatus (known_host(), verified_before(), held(), ...)",
                i + 1
            );
        }
    }
}
