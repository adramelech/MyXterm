//! The three date forms S3 uses, in UTC. No time-zone database, no local time.

use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 86_400;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(crate) fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `YYYYMMDDTHHMMSSZ`, the `x-amz-date` form. Its first eight characters are the credential scope's date.
pub(crate) fn amz_date(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(DAY));
    let s = secs.rem_euclid(DAY);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn compose(date: (i64, i64, i64), time: (i64, i64, i64)) -> Option<i64> {
    let (y, m, d) = date;
    let (hh, mm, ss) = time;
    let ok = (1970..=9999).contains(&y)
        && (1..=12).contains(&m)
        && (1..=31).contains(&d)
        && (0..24).contains(&hh)
        && (0..60).contains(&mm)
        && (0..=60).contains(&ss);
    let days = ok.then(|| days_from_civil(y, m, d))?;
    // 31 February and friends don't survive the round trip.
    (civil_from_days(days) == (y, m, d)).then(|| days * DAY + hh * 3600 + mm * 60 + ss)
}

fn num(s: &str) -> Option<i64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}

/// `2009-10-12T17:50:30.000Z` (listings): seconds since the epoch, fractions dropped.
pub(crate) fn parse_iso8601(s: &str) -> Option<i64> {
    let s = s.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let time = time.split_once('.').map_or(time, |(t, _)| t);
    let mut d = date.split('-');
    let mut t = time.split(':');
    let out = compose(
        (num(d.next()?)?, num(d.next()?)?, num(d.next()?)?),
        (num(t.next()?)?, num(t.next()?)?, num(t.next()?)?),
    );
    (d.next().is_none() && t.next().is_none())
        .then_some(out)
        .flatten()
}

/// `Fri, 24 May 2013 00:00:00 GMT` (HTTP `Date` and `Last-Modified`).
pub(crate) fn parse_http_date(s: &str) -> Option<i64> {
    let mut p = s.split_once(',')?.1.split_whitespace();
    let d = num(p.next()?)?;
    let mon = p.next()?;
    let m = MONTHS.iter().position(|x| *x == mon)? as i64 + 1;
    let y = num(p.next()?)?;
    let mut t = p.next()?.split(':');
    let time = (num(t.next()?)?, num(t.next()?)?, num(t.next()?)?);
    (p.next()? == "GMT").then(|| compose((y, m, d), time))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_dates() {
        assert_eq!(amz_date(1_369_353_600), "20130524T000000Z");
        assert_eq!(
            parse_http_date("Fri, 24 May 2013 00:00:00 GMT"),
            Some(1_369_353_600)
        );
        assert_eq!(
            parse_iso8601("2013-05-24T00:00:00.000Z"),
            Some(1_369_353_600)
        );
        assert_eq!(amz_date(951_827_696), "20000229T123456Z");
        for bad in [
            "",
            "2013-05-24",
            "2013-02-31T00:00:00Z",
            "2013-05-24T25:00:00Z",
            "x-y-zT1:2:3Z",
        ] {
            assert_eq!(parse_iso8601(bad), None, "{bad}");
        }
        assert_eq!(parse_http_date("Fri, 24 May 2013 00:00:00 PST"), None);
    }

    proptest! {
        #[test]
        fn iso_round_trips(secs in 0i64..253_402_300_799) {
            let a = amz_date(secs);
            let iso = format!("{}-{}-{}T{}:{}:{}Z", &a[0..4], &a[4..6], &a[6..8], &a[9..11], &a[11..13], &a[13..15]);
            prop_assert_eq!(parse_iso8601(&iso), Some(secs));
        }

        #[test]
        fn parsers_never_panic(s in any::<String>()) {
            let _ = parse_iso8601(&s);
            let _ = parse_http_date(&s);
        }
    }
}
