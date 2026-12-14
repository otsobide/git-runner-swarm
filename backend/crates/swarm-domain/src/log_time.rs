//! When a runner logged a line.

use std::fmt;

use crate::InvalidValue;

/// When a line was logged: an instant, to the nanosecond, as the engine
/// recorded it, written as RFC 3339 writes times
/// (`2026-11-10T07:07:20.123456789Z`).
///
/// It is kept as seconds and nanoseconds since the Unix epoch, so two
/// times compare as the instants they are, whatever offset each was
/// written with, and one written again comes out in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogTime {
    seconds: i64,
    nanos: u32,
}

/// Seconds since the epoch of `0000-01-01T00:00:00Z`, the earliest time
/// RFC 3339's four digits of year can write.
const EARLIEST: i64 = -62_167_219_200;
/// Seconds since the epoch of `9999-12-31T23:59:59Z`, the latest.
const LATEST: i64 = 253_402_300_799;

const SECONDS_PER_DAY: i64 = 86_400;

impl LogTime {
    /// Reads a time as RFC 3339 writes one, as Docker writes the time of
    /// each line it logs: `2026-11-10T07:07:20.123456789Z`. The fraction
    /// of a second is optional and may have any number of digits, those
    /// past the ninth (below a nanosecond) ignored; the offset is `Z` or
    /// any `+hh:mm` or `-hh:mm`.
    ///
    /// # Errors
    ///
    /// When it is not such a time, or names a day that does not exist.
    pub fn parse(value: &str) -> Result<Self, InvalidValue> {
        read(value.as_bytes()).ok_or_else(|| {
            InvalidValue::new(
                "time",
                format!("`{value}` is not a time as RFC 3339 writes one"),
            )
        })
    }

    /// The whole seconds since the Unix epoch, rounded down: what an
    /// engine that counts in seconds is asked for.
    pub fn unix_seconds(self) -> i64 {
        self.seconds
    }
}

impl fmt::Display for LogTime {
    /// The time in UTC, as RFC 3339 writes it, to as many digits of a
    /// second as the formatter's precision says, nine unless told:
    /// `{}` writes nanoseconds, `{:.3}` milliseconds, `{:.0}` none.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = civil_from_days(self.seconds.div_euclid(SECONDS_PER_DAY));
        let second = self.seconds.rem_euclid(SECONDS_PER_DAY);
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
            second / 3600,
            second % 3600 / 60,
            second % 60
        )?;
        let digits = f.precision().unwrap_or(9).min(9);
        if digits > 0 {
            let dropped = u32::try_from(9 - digits).unwrap_or(0);
            let fraction = self.nanos / 10_u32.pow(dropped);
            write!(f, ".{fraction:0digits$}")?;
        }
        f.write_str("Z")
    }
}

/// The time `value` writes, if it is one.
fn read(value: &[u8]) -> Option<LogTime> {
    if value.len() < 20
        || value[4] != b'-'
        || value[7] != b'-'
        || !matches!(value[10], b'T' | b't')
        || value[13] != b':'
        || value[16] != b':'
    {
        return None;
    }
    let year = number(&value[0..4])?;
    let month = number(&value[5..7])?;
    let day = number(&value[8..10])?;
    let hour = number(&value[11..13])?;
    let minute = number(&value[14..16])?;
    // 60 for a leap second, which counts as the next minute's first.
    let second = number(&value[17..19])?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = &value[19..];
    let mut nanos = 0;
    if let Some(fraction) = rest.strip_prefix(b".") {
        let digits = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        for position in 0..9 {
            let digit = fraction[..digits].get(position).map_or(0, |c| c - b'0');
            nanos = nanos * 10 + u32::from(digit);
        }
        rest = &fraction[digits..];
    }
    let offset = match rest {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), hours @ .., b':', _, _] if hours.len() == 2 => {
            let hours = number(hours)?;
            let minutes = number(&rest[4..6])?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 3600 + minutes * 60;
            if *sign == b'-' { -offset } else { offset }
        }
        _ => return None,
    };

    let seconds =
        days_from_civil(year, month, day) * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second
            - offset;
    (EARLIEST..=LATEST)
        .contains(&seconds)
        .then_some(LogTime { seconds, nanos })
}

/// The number `digits` writes, if they are all digits.
fn number(digits: &[u8]) -> Option<i64> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        digits
            .iter()
            .fold(0, |number, digit| number * 10 + i64::from(digit - b'0')),
    )
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from the Unix epoch to a day of the proleptic Gregorian
/// calendar, as Howard Hinnant's `days_from_civil` counts them.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, month and day so many days from the Unix epoch: the inverse
/// of [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(value: &str) -> LogTime {
        LogTime::parse(value).unwrap()
    }

    #[test]
    fn reads_the_time_docker_writes_to_the_nanosecond() {
        let read = time("2026-11-10T07:07:20.123456789Z");

        assert_eq!(read.unix_seconds(), 1_794_294_440);
        assert_eq!(read.to_string(), "2026-11-10T07:07:20.123456789Z");
    }

    #[test]
    fn reads_a_time_written_with_any_offset_as_the_instant_it_is() {
        let utc = time("2026-11-10T07:07:20.5Z");

        assert_eq!(time("2026-11-10T08:07:20.5+01:00"), utc);
        assert_eq!(time("2026-11-10T01:37:20.5-05:30"), utc);
        assert_eq!(time("2026-11-11T06:07:20.5+23:00"), utc);
        assert_eq!(time("2026-11-10t07:07:20.5z"), utc);
        assert_eq!(
            time("2026-11-10T08:07:20.5+01:00").to_string(),
            "2026-11-10T07:07:20.500000000Z"
        );
    }

    #[test]
    fn reads_a_second_with_any_fraction_or_none() {
        assert_eq!(
            time("2026-11-10T07:07:20Z").to_string(),
            "2026-11-10T07:07:20.000000000Z"
        );
        assert_eq!(
            time("2026-11-10T07:07:20.1Z").to_string(),
            "2026-11-10T07:07:20.100000000Z"
        );
        assert_eq!(
            time("2026-11-10T07:07:20.123456789987Z").to_string(),
            "2026-11-10T07:07:20.123456789Z"
        );
    }

    #[test]
    fn writes_as_many_digits_of_a_second_as_it_is_asked_for() {
        let read = time("2026-11-10T07:07:20.123456789Z");

        assert_eq!(format!("{read:.3}"), "2026-11-10T07:07:20.123Z");
        assert_eq!(format!("{read:.0}"), "2026-11-10T07:07:20Z");
        assert_eq!(format!("{read:.12}"), "2026-11-10T07:07:20.123456789Z");
    }

    #[test]
    fn orders_times_as_the_instants_they_are() {
        assert!(time("2026-11-10T07:07:20.000000001Z") > time("2026-11-10T07:07:20Z"));
        assert!(time("2026-11-10T08:00:00+02:00") < time("2026-11-10T07:00:00Z"));
    }

    #[test]
    fn counts_the_days_of_every_calendar_month_and_leap_year() {
        assert_eq!(
            time("2024-02-29T00:00:00Z").to_string(),
            "2024-02-29T00:00:00.000000000Z"
        );
        assert!(LogTime::parse("2000-02-29T00:00:00Z").is_ok());
        assert!(LogTime::parse("2023-02-29T00:00:00Z").is_err());
        assert!(LogTime::parse("1900-02-29T00:00:00Z").is_err());
        assert!(LogTime::parse("2026-04-31T00:00:00Z").is_err());
        assert_eq!(
            time("2026-12-31T23:59:60Z").to_string(),
            "2027-01-01T00:00:00.000000000Z"
        );
    }

    #[test]
    fn reads_and_writes_times_before_the_epoch_and_at_the_ends_of_the_calendar() {
        for written in [
            "1969-12-31T23:59:59.500000000Z",
            "0001-01-01T00:00:00.000000000Z",
            "0000-01-01T00:00:00.000000000Z",
            "9999-12-31T23:59:59.999999999Z",
        ] {
            assert_eq!(time(written).to_string(), written);
        }
        assert_eq!(time("1969-12-31T23:59:59.5Z").unix_seconds(), -1);
        assert!(LogTime::parse("0000-01-01T00:00:00+00:01").is_err());
        assert!(LogTime::parse("9999-12-31T23:59:59-00:01").is_err());
    }

    #[test]
    fn refuses_what_is_not_a_time_as_rfc_3339_writes_one() {
        for value in [
            "",
            "yesterday",
            "2026-11-10",
            "2026-11-10T07:07:20",
            "2026-11-10 07:07:20Z",
            "2026-11-10T07:07:20.Z",
            "2026-11-10T07:07:20+0100",
            "2026-11-10T07:07:20+01:00 ",
            "2026-13-10T07:07:20Z",
            "2026-11-00T07:07:20Z",
            "2026-11-10T24:07:20Z",
            "2026-11-10T07:60:20Z",
            "2026-11-10T07:07:61Z",
            "2026-11-10T07:07:20+24:00",
            "+026-11-10T07:07:20Z",
            "２026-11-10T07:07:20Z",
        ] {
            let error = LogTime::parse(value).unwrap_err();
            assert_eq!(error.field(), "time");
            assert_eq!(
                error.reason(),
                format!("`{value}` is not a time as RFC 3339 writes one")
            );
        }
    }
}
