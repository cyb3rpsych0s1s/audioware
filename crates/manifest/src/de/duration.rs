//! Human-friendly durations (e.g. `120ms`, `1.2s`, `1m 30s`), powered by [jiff].
//!
//! Replaces the deprecated `humantime` / `humantime-serde`:
//! every input previously accepted by `humantime` still parses to the exact same value.
//!
//! [jiff]'s friendly format is tried first; when it fails, a fallback reproduces
//! `humantime`'s grammar for what `jiff` deliberately rejects on unsigned durations:
//! - calendar units (`d`, `w`, `M`, `y`, ...), using `humantime`'s fixed lengths
//! - units in any order and/or repeated (e.g. `500ms 1s`)
//! - surrounding whitespace and a bare `0`

use std::{fmt, time::Duration};

use jiff::fmt::friendly::SpanParser;

static PARSER: SpanParser = SpanParser::new();

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// `humantime` unit designators and their length in nanoseconds.
const UNITS: &[(&[&str], u128)] = &[
    (&["nsec", "ns"], 1),
    (&["usec", "us"], 1_000),
    (&["msec", "ms"], 1_000_000),
    (&["seconds", "second", "sec", "s"], NANOS_PER_SEC),
    (&["minutes", "minute", "min", "m"], 60 * NANOS_PER_SEC),
    (&["hours", "hour", "hr", "h"], 3_600 * NANOS_PER_SEC),
    (&["days", "day", "d"], 86_400 * NANOS_PER_SEC),
    (&["weeks", "week", "w"], 604_800 * NANOS_PER_SEC),
    // humantime: 1 month = 30.44 days
    (&["months", "month", "M"], 2_630_016 * NANOS_PER_SEC),
    // humantime: 1 year = 365.25 days
    (&["years", "year", "y"], 31_557_600 * NANOS_PER_SEC),
];

/// Error returned when a duration cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Parse a human-friendly duration.
pub fn parse(input: &str) -> Result<Duration, Error> {
    let trimmed = input.trim();
    match PARSER.parse_unsigned_duration(trimmed) {
        Ok(duration) => Ok(duration),
        Err(e) => humantime_compat(trimmed).ok_or_else(|| Error(format!("{input:?}: {e}"))),
    }
}

/// `humantime` grammar: one or more `<number>[.<fraction>] <unit>` separated by optional whitespace,
/// or a bare zero.
fn humantime_compat(input: &str) -> Option<Duration> {
    if !input.is_empty() && input.bytes().all(|b| b == b'0') {
        return Some(Duration::ZERO);
    }
    let mut rest = input;
    let mut total: u128 = 0;
    let mut any = false;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let (int, tail) = rest.split_at(digits);
        let (frac, tail) = match tail.strip_prefix('.') {
            Some(tail) => {
                let len = tail.bytes().take_while(u8::is_ascii_digit).count();
                tail.split_at(len)
            }
            None => ("", tail),
        };
        let tail = tail.trim_start();
        let unit_len = tail.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (unit, tail) = tail.split_at(unit_len);
        let nanos = UNITS
            .iter()
            .find_map(|(names, nanos)| names.contains(&unit).then_some(*nanos))?;
        let int: u128 = int.parse().ok()?;
        let mut value = int.checked_mul(nanos)?;
        if !frac.is_empty() {
            // truncating, like humantime
            let frac = &frac[..frac.len().min(30)];
            let numerator: u128 = frac.parse().ok()?;
            let denominator = 10u128.checked_pow(frac.len() as u32)?;
            value = value.checked_add(numerator.checked_mul(nanos)? / denominator)?;
        }
        total = total.checked_add(value)?;
        any = true;
        rest = tail.trim_start();
    }
    if !any {
        return None;
    }
    let secs = u64::try_from(total / NANOS_PER_SEC).ok()?;
    Some(Duration::new(secs, (total % NANOS_PER_SEC) as u32))
}

struct Visitor;

impl serde::de::Visitor<'_> for Visitor {
    type Value = Duration;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a duration (e.g. 120ms, 1.2s, 1m 30s)")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        parse(v).map_err(E::custom)
    }
}

struct OptionVisitor;

impl<'de> serde::de::Visitor<'de> for OptionVisitor {
    type Value = Option<Duration>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an optional duration (e.g. 120ms, 1.2s, 1m 30s)")
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_str(Visitor).map(Some)
    }
}

/// `#[serde(with = "...::duration::required")]` for [`Duration`].
pub mod required {
    use std::time::Duration;

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        d.deserialize_str(super::Visitor)
    }
}

/// `#[serde(with = "...::duration::optional", default)]` for [`Option<Duration>`].
pub mod optional {
    use std::time::Duration;

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Duration>, D::Error> {
        d.deserialize_option(super::OptionVisitor)
    }
}

/// Format a duration the same way `humantime::format_duration` did (e.g. `1s 500ms`, `2ms 100us`).
///
/// note: unlike `humantime`, durations of a day or more are expressed in hours (e.g. `25h`).
pub fn format(duration: Duration) -> String {
    use jiff::fmt::friendly::{Designator, SpanPrinter};
    static PRINTER: SpanPrinter = SpanPrinter::new().designator(Designator::HumanTime);
    PRINTER.unsigned_duration_to_string(&duration)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde::Deserialize;
    use test_case::test_case;

    /// Expected values were generated with `humantime` 2.4.0 before migrating to `jiff`.
    #[test_case("0", 0, 0 ; "bare zero")]
    #[test_case("0s", 0, 0 ; "zero seconds")]
    #[test_case("120ms", 0, 120_000_000 ; "milliseconds")]
    #[test_case("9s", 9, 0 ; "seconds")]
    #[test_case("1.2s", 1, 200_000_000 ; "fractional seconds")]
    #[test_case("8s", 8, 0 ; "seconds 8")]
    #[test_case("10s", 10, 0 ; "seconds 10")]
    #[test_case("0.5s", 0, 500_000_000 ; "half second")]
    #[test_case("1.25s", 1, 250_000_000 ; "fractional seconds 2 digits")]
    #[test_case("0.0021s", 0, 2_100_000 ; "fractional seconds 4 digits")]
    #[test_case("1ns", 0, 1 ; "ns")]
    #[test_case("1nsec", 0, 1 ; "nsec")]
    #[test_case("1us", 0, 1_000 ; "us")]
    #[test_case("1usec", 0, 1_000 ; "usec")]
    #[test_case("1µs", 0, 1_000 ; "micro sign")]
    #[test_case("1ms", 0, 1_000_000 ; "ms")]
    #[test_case("1msec", 0, 1_000_000 ; "msec")]
    #[test_case("250 ms", 0, 250_000_000 ; "space before unit")]
    #[test_case("1sec", 1, 0 ; "sec")]
    #[test_case("2secs", 2, 0 ; "secs")]
    #[test_case("1second", 1, 0 ; "second")]
    #[test_case("2seconds", 2, 0 ; "seconds plural")]
    #[test_case("1m", 60, 0 ; "m")]
    #[test_case("1min", 60, 0 ; "min")]
    #[test_case("2mins", 120, 0 ; "mins")]
    #[test_case("1minute", 60, 0 ; "minute")]
    #[test_case("2minutes", 120, 0 ; "minutes")]
    #[test_case("1.5m", 90, 0 ; "fractional minutes")]
    #[test_case("1h", 3_600, 0 ; "h")]
    #[test_case("1hr", 3_600, 0 ; "hr")]
    #[test_case("2hrs", 7_200, 0 ; "hrs")]
    #[test_case("1hour", 3_600, 0 ; "hour")]
    #[test_case("2hours", 7_200, 0 ; "hours")]
    #[test_case("2.5h", 9_000, 0 ; "fractional hours")]
    #[test_case("1s 500ms", 1, 500_000_000 ; "compound with space")]
    #[test_case("1s500ms", 1, 500_000_000 ; "compound without space")]
    #[test_case("1m 30s", 90, 0 ; "minutes and seconds")]
    #[test_case("1m30s", 90, 0 ; "minutes and seconds without space")]
    #[test_case("2h30m", 9_000, 0 ; "hours and minutes")]
    #[test_case("1h 2m 3s 4ms 5us 6ns", 3_723, 4_005_006 ; "every sub-day unit")]
    #[test_case("500ms 1s", 1, 500_000_000 ; "units out of order")]
    #[test_case("1s 1s", 2, 0 ; "repeated unit")]
    #[test_case(" 1s", 1, 0 ; "leading whitespace")]
    #[test_case("1s ", 1, 0 ; "trailing whitespace")]
    #[test_case(" 1s ", 1, 0 ; "surrounding whitespace")]
    #[test_case("1  s", 1, 0 ; "multiple spaces before unit")]
    #[test_case("1s  500ms", 1, 500_000_000 ; "multiple spaces between units")]
    #[test_case("1d", 86_400, 0 ; "d")]
    #[test_case("1day", 86_400, 0 ; "day")]
    #[test_case("2days", 172_800, 0 ; "days")]
    #[test_case("1.5d", 129_600, 0 ; "fractional days")]
    #[test_case("1w", 604_800, 0 ; "w")]
    #[test_case("1week", 604_800, 0 ; "week")]
    #[test_case("2weeks", 1_209_600, 0 ; "weeks")]
    #[test_case("1M", 2_630_016, 0 ; "M")]
    #[test_case("1month", 2_630_016, 0 ; "month")]
    #[test_case("2months", 5_260_032, 0 ; "months")]
    #[test_case("1y", 31_557_600, 0 ; "y")]
    #[test_case("1year", 31_557_600, 0 ; "year")]
    #[test_case("2years", 63_115_200, 0 ; "years")]
    #[test_case("0.5y", 15_778_800, 0 ; "fractional years")]
    #[test_case("1y 1M 1w 1d 1h 1m 1s", 34_882_477, 0 ; "every calendar unit")]
    fn parses_like_humantime(input: &str, secs: u64, nanos: u32) {
        assert_eq!(super::parse(input), Ok(Duration::new(secs, nanos)));
    }

    /// Also rejected by `humantime` 2.4.0.
    #[test_case("" ; "empty")]
    #[test_case(" " ; "blank")]
    #[test_case("s" ; "unit only")]
    #[test_case("abc" ; "garbage")]
    #[test_case("1x" ; "unknown unit")]
    #[test_case("1" ; "missing unit")]
    #[test_case("-1s" ; "negative")]
    #[test_case("1.2.3s" ; "multiple decimal points")]
    #[test_case("1e3ms" ; "scientific notation")]
    #[test_case("1_000ms" ; "digit separators")]
    #[test_case("PT1S" ; "ISO 8601 time")]
    #[test_case("P1D" ; "ISO 8601 date")]
    #[test_case("18446744073709551616s" ; "overflow")]
    fn rejects_like_humantime(input: &str) {
        assert!(super::parse(input).is_err(), "{input:?}");
    }

    /// Expected values were generated with `humantime::format_duration` 2.4.0.
    #[test_case(0.0, "0s" ; "zero")]
    #[test_case(1e-9, "1ns" ; "nanosecond")]
    #[test_case(1e-6, "1us" ; "microsecond")]
    #[test_case(0.001, "1ms" ; "millisecond")]
    #[test_case(0.0021, "2ms 100us" ; "ms and us")]
    #[test_case(0.12, "120ms" ; "120ms")]
    #[test_case(0.5, "500ms" ; "half second")]
    #[test_case(1.0, "1s" ; "second")]
    #[test_case(1.2, "1s 200ms" ; "1.2s")]
    #[test_case(1.5, "1s 500ms" ; "1.5s")]
    #[test_case(9.0, "9s" ; "9s")]
    #[test_case(59.999, "59s 999ms" ; "just under a minute")]
    #[test_case(60.0, "1m" ; "minute")]
    #[test_case(61.5, "1m 1s 500ms" ; "minute second ms")]
    #[test_case(90.0, "1m 30s" ; "90s")]
    #[test_case(3599.0, "59m 59s" ; "just under an hour")]
    #[test_case(3600.0, "1h" ; "hour")]
    #[test_case(3661.001, "1h 1m 1s 1ms" ; "hour minute second ms")]
    #[test_case(0.1 + 0.2, "300ms" ; "float imprecision")]
    #[test_case(1.0 / 3.0, "333ms 333us 333ns" ; "third of a second")]
    fn formats_like_humantime(secs: f64, expected: &str) {
        assert_eq!(super::format(Duration::from_secs_f64(secs)), expected);
    }

    #[derive(Debug, Deserialize)]
    struct Fields {
        #[serde(with = "super::required")]
        required: Duration,
        #[serde(with = "super::optional", default)]
        optional: Option<Duration>,
    }

    #[test_case("required: 1s\noptional: 120ms", Duration::from_secs(1), Some(Duration::from_millis(120)) ; "both")]
    #[test_case("required: 1s", Duration::from_secs(1), None ; "optional missing")]
    #[test_case("required: 1s\noptional: ~", Duration::from_secs(1), None ; "optional null")]
    #[test_case("required: 1s\noptional:", Duration::from_secs(1), None ; "optional empty")]
    #[test_case("required: '1m 30s'\noptional: \"2days\"", Duration::from_secs(90), Some(Duration::from_secs(172_800)) ; "quoted")]
    fn deserializes(yaml: &str, required: Duration, optional: Option<Duration>) {
        let fields: Fields = serde_saphyr::from_str(yaml).unwrap();
        assert_eq!(fields.required, required);
        assert_eq!(fields.optional, optional);
    }

    #[test_case("optional: 1s" ; "required missing")]
    #[test_case("required: 1x" ; "required invalid")]
    #[test_case("required: 1s\noptional: 1x" ; "optional invalid")]
    #[test_case("required: 1" ; "bare number is not a duration")]
    fn fails_to_deserialize(yaml: &str) {
        assert!(serde_saphyr::from_str::<Fields>(yaml).is_err(), "{yaml:?}");
    }
}
