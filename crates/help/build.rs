//! Puts the pages of `docs/user` and the packed list of third-party licences into the crate, so help needs no network
//! and no files beside the program. The release workflow writes the full list before it builds.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let root =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it")).join("../..");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets it"));
    let docs = root.join("docs/user");
    println!("cargo:rerun-if-changed={}", docs.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&docs)
        .expect("docs/user")
        .map(|f| f.expect("a file of docs/user").path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    files.sort();
    let mut code = String::from("pub(crate) const PAGES: &[(&str, &str)] = &[\n");
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f.file_stem().expect("a name").to_string_lossy();
        // The text itself, not a path: a Windows checkout may have CRLF line ends.
        let text = std::fs::read_to_string(f)
            .expect("a page is UTF-8")
            .replace("\r\n", "\n");
        writeln!(code, "    ({name:?}, {text:?}),").expect("a string");
    }
    code.push_str("];\n");
    std::fs::write(out.join("pages.rs"), code).expect("write");
    let licences = root.join("THIRD_PARTY_LICENSES.md");
    println!("cargo:rerun-if-changed={}", licences.display());
    let text = std::fs::read(&licences).expect("THIRD_PARTY_LICENSES.md");
    let packed = miniz_oxide::deflate::compress_to_vec(&text, 9);
    std::fs::write(out.join("licences.deflate"), packed).expect("write");
}
