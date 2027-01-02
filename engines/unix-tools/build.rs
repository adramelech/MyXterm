//! The Windows manifest: UTF-8 for the C code, and paths longer than 260 characters.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let manifest = embed_manifest::new_manifest("MyXterm.UnixTools")
            .active_code_page(embed_manifest::manifest::ActiveCodePage::Utf8)
            .long_path_aware(embed_manifest::manifest::Setting::Enabled);
        if let Err(err) = embed_manifest::embed_manifest(manifest) {
            panic!("cannot embed the manifest: {err}");
        }
    }
}
