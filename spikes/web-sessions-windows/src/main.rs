//! The Windows spike for web sessions (PROTO-008): each check says PASS or FAIL in `results.txt`, with pictures beside it.
//! It moves the mouse and types: only on a machine nobody works at. `web-spike [tree|focus|rules|more|ime|scale|quiet|policy|numbers|show]…`

#[cfg(windows)]
mod checks;
#[cfg(windows)]
mod page;
#[cfg(windows)]
mod server;
#[cfg(windows)]
mod view;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    checks::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only.");
}
