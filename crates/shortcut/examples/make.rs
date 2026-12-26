//! By hand: `cargo run -p myxterm-shortcut --example make -- windows out.lnk C:\Windows\System32\cmd.exe /c echo`.

use myxterm_shortcut::{Os, Shortcut};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let os = match args.next().as_deref() {
        Some("windows") => Os::Windows,
        Some("linux") => Os::Linux,
        Some("mac") => Os::Mac,
        _ => return Err("windows, linux or mac".into()),
    };
    let (out, program) = (args.next().ok_or("file")?, args.next().ok_or("program")?);
    let s = Shortcut {
        name: "A test".into(),
        program: program.into(),
        args: args.collect(),
        icon: None,
    };
    s.make(os)
        .map_err(|e| format!("{e:?}"))?
        .write(out.as_ref())?;
    Ok(())
}
