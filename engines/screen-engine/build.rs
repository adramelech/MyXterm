//! Windows only:
//! - the version resource: Task Manager, Explorer and a virus scanner's message say "MyXterm screen sharing" (review of
//!   SRV-102, R1-M14), plus the app icon;
//! - the manifest: no more rights than the app, sizes in real pixels on every monitor;
//! - `/DEPENDENTLOADFLAG:0x800` (`LOAD_LIBRARY_SEARCH_SYSTEM32`): the program's own imports come from System32, not from
//!   its folder.

/// Rights as the app has them, no virtual folders, the systems it was made for, and monitors as they are.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="org.myxterm.MyXterm.ScreenSharing" version="{version}" processorArchitecture="*"/>
  <description>MyXterm screen sharing</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-env-changed=MYXTERM_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/windows/myxterm.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    let version = std::env::var("MYXTERM_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").expect("cargo sets it"));
    let [major, minor, patch] = numeric_version(&version);
    let manifest =
        std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    // Not canonicalized: on Windows that gives a `\\?\` path, which rc.exe does not take.
    let icon = manifest
        .join("..")
        .join("..")
        .join("packaging")
        .join("windows")
        .join("myxterm.ico");
    let rc_str = |s: &str| s.replace('\\', "\\\\").replace('"', "\"\"");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets it"));
    let manifest_file = out.join("screen-sharing.manifest");
    let text = MANIFEST.replace("{version}", &format!("{major}.{minor}.{patch}.0"));
    std::fs::write(&manifest_file, text).expect("write the manifest");
    let rc = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 24 "{manifest_file}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Pavel Stegnii"
      VALUE "FileDescription", "MyXterm screen sharing"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "myxterm-screen-engine"
      VALUE "LegalCopyright", "(c) 2026 Pavel Stegnii and MyXterm contributors. Apache-2.0."
      VALUE "OriginalFilename", "myxterm-screen-engine.exe"
      VALUE "ProductName", "MyXterm"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = rc_str(&icon.display().to_string()),
        manifest_file = rc_str(&manifest_file.display().to_string()),
        version = rc_str(&version),
    );
    let out = out.join("myxterm-screen-engine.rc");
    std::fs::write(&out, rc).expect("write myxterm-screen-engine.rc");
    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_optional()
        .expect("compile the Windows resource (rc.exe from the Windows SDK)");
}

/// `0.4.0`, `0.4.0-rc.1`, `0.0.0-dev+abc1234` → `[0, 4, 0]` (a part that isn't a 16-bit number becomes 0).
fn numeric_version(v: &str) -> [u16; 3] {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let mut parts = core.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    [
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    ]
}
