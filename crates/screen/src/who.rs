//! Which program on this computer is at the other end of a connection: a guest behind a tunnel comes from the tunnel's
//! program. Only a hint for the person; any program can have any name.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::SystemTime;

/// The most rows that are looked at.
pub(crate) const ROWS: usize = 100_000;
/// State, address and port here, address and port there, process. Addresses and ports as they are on the wire.
pub(crate) const COLUMNS: usize = 6;

/// The process that has the end `at` in Windows' table of connections (`MIB_TCPTABLE_OWNER_PID`): a number of rows, then
/// the rows. `None` when it isn't clear: nobody, or more than one.
pub(crate) fn owner(table: &[u32], at: SocketAddrV4) -> Option<u32> {
    let (count, rows) = table.split_first()?;
    let port = |p: u32| {
        let [a, b, ..] = p.to_ne_bytes();
        u16::from_be_bytes([a, b])
    };
    let mut found = None;
    let rows = rows.as_chunks::<COLUMNS>().0.iter();
    for &[_, ip, from, _, _, process] in rows.take((*count as usize).min(ROWS)) {
        // A connection that is over belongs to process 0.
        if Ipv4Addr::from(ip.to_ne_bytes()) != *at.ip() || port(from) != at.port() || process == 0 {
            continue;
        }
        if found.is_some_and(|p| p != process) {
            return None;
        }
        found = Some(process);
    }
    found
}

/// Whether a process that Windows says was `born` (tenths of a microsecond since 1601) was there at `then`.
pub(crate) fn before(born: u64, then: SystemTime) -> bool {
    /// From 1601 to 1970, in seconds.
    const TO_1970: u64 = 11_644_473_600;
    let Ok(then) = then.duration_since(SystemTime::UNIX_EPOCH) else {
        return false;
    };
    u128::from(born) <= then.as_nanos() / 100 + u128::from(TO_1970) * 10_000_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// 2026-12-31 16:46:40 UTC is 1,798,735,600 s after 1970 and 13,443,209,200 s after 1601.
    #[test]
    fn who_came_later_did_not_connect() {
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_735_600);
        let born = 13_443_209_200 * 10_000_000;
        assert!(before(born - 1, then));
        assert!(before(born, then));
        assert!(!before(born + 1, then));
        assert!(!before(1, SystemTime::UNIX_EPOCH - Duration::from_secs(1)));
    }

    fn row(ip: [u8; 4], port: u16, process: u32) -> [u32; COLUMNS] {
        let [a, b] = port.to_be_bytes();
        let far = [u32::from_ne_bytes([127, 0, 0, 1]), 0];
        let (ip, port) = (u32::from_ne_bytes(ip), u32::from_ne_bytes([a, b, 0, 0]));
        [5, ip, port, far[0], far[1], process]
    }

    fn table(rows: &[[u32; COLUMNS]]) -> Vec<u32> {
        let mut t = vec![rows.len() as u32];
        t.extend(rows.concat());
        t
    }

    #[test]
    fn the_far_end_has_one_owner() {
        const HERE: [u8; 4] = [127, 0, 0, 1];
        let at = SocketAddrV4::new(HERE.into(), 50_001);
        let all = [
            row(HERE, 5901, 10),
            row([192, 0, 2, 1], 50_001, 11),
            row(HERE, 50_001, 0),
            row(HERE, 50_001, 12),
            row(HERE, 50_001, 12),
        ];
        assert_eq!(owner(&table(&all), at), Some(12));
        assert_eq!(owner(&table(&all[..3]), at), None);
        // Two programs at one end: it says nothing instead of the wrong one.
        let two = [all[3], row(HERE, 50_001, 13)];
        assert_eq!(owner(&table(&two), at), None);
    }

    #[test]
    fn a_table_that_lies_about_its_size() {
        let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1);
        let mut t = table(&[row([127, 0, 0, 1], 1, 7)]);
        t[0] = u32::MAX;
        assert_eq!(owner(&t, at), Some(7));
        assert_eq!(owner(&t[..4], at), None);
        t[0] = 0;
        assert_eq!(owner(&t, at), None);
        assert_eq!(owner(&[], at), None);
    }
}
