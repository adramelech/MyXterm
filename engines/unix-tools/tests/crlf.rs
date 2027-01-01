//! Scripts saved with Windows line ends. The reader is in our copy of brush-core, whose own tests need crates that we
//! don't have here; so its file is built into this test as well.

mod common;

#[allow(
    dead_code,
    unreachable_pub,
    reason = "the shell uses it, here only its tests do"
)]
#[path = "../vendor/brush-core/src/crlf.rs"]
mod reader;

/// Windows only: elsewhere a CR in a script is what it says.
#[test]
#[cfg(windows)]
fn a_script_with_windows_line_ends() {
    let place = common::Place::new();
    let script = "#!/bin/sh\r\nif [ \"$1\" = a ]; then\r\n  echo yes\r\nfi\r\nfor i in 1 2; do\r\necho \"i=$i.\"\r\ndone\r\ncat <<EOF\r\nhere\r\nEOF\r\n";
    place.file("dos.sh", script);
    for line in ["sh dos.sh a", "./dos.sh a", "set -- a; . ./dos.sh"] {
        assert_eq!(place.out(line), "yes\ni=1.\ni=2.\nhere\n", "{line}");
    }
}
