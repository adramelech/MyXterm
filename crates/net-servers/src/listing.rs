//! How a folder is shown to SFTP and FTP clients. Owner, group and rights are always the same: the real ones would tell a
//! stranger about this computer, and mean nothing to the client.

use crate::share::Item;

/// `rw-r--r--` and `rwxr-xr-x`.
pub const FILE_MODE: u32 = 0o100_644;
pub const FOLDER_MODE: u32 = 0o040_755;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// Older than this, `ls` writes the year and no time.
const HALF_A_YEAR: i64 = 182 * 86_400;

/// Year, month, day, hour, minute, second in UTC. Times before 1970 are 1970.
pub fn date(unix: i64) -> (i64, u8, u8, u8, u8, u8) {
    // Year 9999: no protocol here can write more.
    let t = unix.clamp(0, 253_402_300_799);
    let (days, s) = (t / 86_400, t % 86_400);
    // Days to a date (Howard Hinnant's algorithm, for dates after 1970).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let small = |n: i64| n as u8;
    (
        year,
        small(month),
        small(doy - (153 * mp + 2) / 5 + 1),
        small(s / 3600),
        small(s / 60 % 60),
        small(s % 60),
    )
}

/// One line as `ls -l` writes it; `now`: Unix time.
pub fn long_line(i: &Item, now: i64) -> String {
    let (y, m, d, h, min, _) = date(i.changed);
    let month = MONTHS[usize::from(m - 1) % 12];
    let near = (now - HALF_A_YEAR..=now + 3600).contains(&i.changed);
    let when = match near {
        true => format!("{month} {d:>2} {h:02}:{min:02}"),
        false => format!("{month} {d:>2}  {y}"),
    };
    let rights = match i.folder {
        true => "drwxr-xr-x",
        false => "-rw-r--r--",
    };
    format!(
        "{rights}    1 myxterm  myxterm  {:>12} {when} {}",
        i.size, i.name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for (t, want) in [
            (-5, (1970, 1, 1, 0, 0, 0)),
            (951_782_399, (2000, 2, 28, 23, 59, 59)),
            (951_782_400, (2000, 2, 29, 0, 0, 0)),
            (1_798_675_200, (2026, 12, 31, 0, 0, 0)),
            (4_107_542_400, (2100, 3, 1, 0, 0, 0)),
            (i64::MAX, (9999, 12, 31, 23, 59, 59)),
        ] {
            assert_eq!(date(t), want, "{t}");
        }
    }

    /// The line clients take apart, and nothing of this computer in it.
    #[test]
    fn lines_like_ls() {
        let now = 1_798_675_200;
        let line = |name: &str, folder, changed| {
            let name = name.to_string();
            let i = Item {
                name,
                folder,
                size: 4711,
                changed,
            };
            long_line(&i, now)
        };
        assert_eq!(
            line("fw 2.bin", false, now - 60),
            "-rw-r--r--    1 myxterm  myxterm          4711 Dec 30 23:59 fw 2.bin"
        );
        assert_eq!(
            line("ios", true, 951_782_400),
            "drwxr-xr-x    1 myxterm  myxterm          4711 Feb 29  2000 ios"
        );
    }
}
