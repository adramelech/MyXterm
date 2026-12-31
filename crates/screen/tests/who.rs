//! A real connection of this computer, and Windows' own table.
#![cfg(windows)]

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, SystemTime};

use myxterm_screen::win::program_at;

#[test]
fn the_program_at_the_other_end() {
    let door = TcpListener::bind("127.0.0.1:0").unwrap();
    let guest = TcpStream::connect(door.local_addr().unwrap()).unwrap();
    let (_here, at) = door.accept().unwrap();
    assert_eq!(at, guest.local_addr().unwrap());
    let me = std::env::current_exe().unwrap();
    let name = me.file_name().unwrap().to_string_lossy().into_owned();
    // Windows cuts nothing off here: a name has room for 260 characters.
    let now = SystemTime::now();
    assert_eq!(program_at(at, now), Some(name));
    // A process that is younger than the connection got the number later.
    assert_eq!(program_at(at, now - Duration::from_secs(86_400)), None);
    assert_eq!(program_at("192.0.2.1:9".parse().unwrap(), now), None);
    let six: SocketAddr = "[::1]:9".parse().unwrap();
    assert_eq!(program_at(six, now), None);
}
