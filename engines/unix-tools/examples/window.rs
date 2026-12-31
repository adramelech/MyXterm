//! For the tests: a program as Windows builds those with a window, so it isn't attached to the console. It writes
//! the first file at once and the second after two seconds.
#![windows_subsystem = "windows"]

fn main() {
    let mut files = std::env::args_os().skip(1);
    std::fs::write(files.next().expect("a file"), "").expect("the file");
    std::thread::sleep(std::time::Duration::from_secs(2));
    std::fs::write(files.next().expect("a file"), "").expect("the file");
}
