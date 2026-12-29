//! Inclusive scalar ranges. Unqualified 1kb covers one whole display
//! bucket. An explicit comparator (e.g. =1kb) targets the exact value.
use super::{INVALID, Result};
use chrono::{DateTime, Datelike, Months, NaiveDate, NaiveDateTime, TimeDelta};
use drift_core::v1::SearchIndexEntries;

#[derive(Clone, Copy)]
pub(super) struct Clock {
    local: Option<NaiveDateTime>,
    offset: TimeDelta,
}

impl Clock {
    pub fn new(input: &SearchIndexEntries) -> Result<Self> {
        if input.utc_offset_seconds.unsigned_abs() >= 86400 {
            return Err(INVALID);
        }
        let offset = TimeDelta::seconds(i64::from(input.utc_offset_seconds));
        let local = input
            .reference_unix_ms
            .and_then(DateTime::from_timestamp_millis)
            .and_then(|utc| utc.naive_utc().checked_add_signed(offset));
        Ok(Self { local, offset })
    }
    fn milliseconds(self, at: NaiveDateTime) -> Option<i128> {
        let utc = at.checked_sub_signed(self.offset)?;
        Some(i128::from(utc.and_utc().timestamp_millis()))
    }

    // A rolling duration starts at the same time of day. The previous
    // calendar unit (prevweek, prevmonth) has two midnight boundaries.
    fn rolling(self, text: &str) -> Option<(i128, i128)> {
        let now = self.local?;
        let amount = text
            .strip_prefix("last")
            .or_else(|| text.strip_prefix("past"))
            .unwrap_or(text);
        let n = amount.find(|c: char| !c.is_ascii_digit())?;
        let count = if n == 0 {
            1
        } else {
            amount[..n].parse::<u32>().ok()?
        };
        if count == 0 {
            return None;
        }
        let delta = |seconds: i64| {
            now.checked_sub_signed(TimeDelta::try_seconds(i64::from(count) * seconds)?)
        };
        let start = match &amount[n..] {
            "s" | "sec" | "secs" | "second" | "seconds" => delta(1)?,
            "m" | "min" | "mins" | "minute" | "minutes" => delta(60)?,
            "h" | "hour" | "hours" => delta(3600)?,
            "d" | "day" | "days" => delta(86_400)?,
            "w" | "week" | "weeks" => delta(7 * 86_400)?,
            "month" | "months" => now.checked_sub_months(Months::new(count))?,
            "y" | "year" | "years" => {
                now.checked_sub_months(Months::new(count.checked_mul(12)?))?
            }
            _ => return None,
        };
        Some((self.milliseconds(start)?, self.milliseconds(now)?))
    }

    fn dates(self, text: &str) -> Option<(i128, i128)> {
        let today = self.local.map(|d| d.date());
        let (start, end) = match text {
            "today" => (today?, today?.succ_opt()?),
            "yesterday" => (today?.pred_opt()?, today?),
            "tomorrow" => (today?.succ_opt()?, today?.succ_opt()?.succ_opt()?),
            "thisweek" | "prevweek" => {
                let mut start = today?.checked_sub_signed(TimeDelta::days(i64::from(
                    today?.weekday().num_days_from_monday(),
                )))?;
                if text == "prevweek" {
                    start = start.checked_sub_signed(TimeDelta::days(7))?;
                }
                (start, start.checked_add_signed(TimeDelta::days(7))?)
            }
            "thismonth" | "prevmonth" => {
                let mut start = today?.with_day(1)?;
                if text == "prevmonth" {
                    start = start.checked_sub_months(Months::new(1))?;
                }
                (start, start.checked_add_months(Months::new(1))?)
            }
            "thisyear" | "prevyear" => {
                let year = today?.year() - i32::from(text == "prevyear");
                (
                    NaiveDate::from_ymd_opt(year, 1, 1)?,
                    NaiveDate::from_ymd_opt(year + 1, 1, 1)?,
                )
            }
            _ if text.ends_with(|c: char| c.is_ascii_alphabetic()) => return self.rolling(text),
            _ => {
                let normalized = text.replace('/', "-");
                if let Some((date, time)) = normalized.split_once(['t', ' ']) {
                    let (stamp, precision) = timestamp(day(date)?, time)?;
                    let t = self.milliseconds(stamp)?;
                    return Some((t, t + precision - 1));
                }
                let digits = text.bytes().all(|c| c.is_ascii_digit());
                if digits && matches!(text.len(), 2 | 4) {
                    let mut y = text.parse::<i32>().ok()?;
                    if text.len() == 2 {
                        y += today?.year().div_euclid(100) * 100;
                    }
                    (
                        NaiveDate::from_ymd_opt(y, 1, 1)?,
                        NaiveDate::from_ymd_opt(y + 1, 1, 1)?,
                    )
                } else if let Some(start) = month(&normalized) {
                    (start, start.checked_add_months(Months::new(1))?)
                } else {
                    let day = day(&normalized)?;
                    (day, day.succ_opt()?)
                }
            }
        };
        Some((
            self.milliseconds(start.and_hms_opt(0, 0, 0)?)?,
            self.milliseconds(end.and_hms_opt(0, 0, 0)?)? - 1,
        ))
    }
}

fn month(value: &str) -> Option<NaiveDate> {
    let (year, month) = if let Some((a, b)) = value.split_once('-') {
        if b.contains('-') {
            return None;
        }
        if a.len() == 4 {
            (a, b)
        } else if b.len() == 4 {
            (b, a)
        } else {
            return None;
        }
    } else if value.len() == 6
        && (value.starts_with("19") || value.starts_with("20"))
        && value.bytes().all(|c| c.is_ascii_digit())
    {
        value.split_at(4)
    } else {
        return None;
    };
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, 1)
}

fn day(value: &str) -> Option<NaiveDate> {
    if value.len() == 6 && value.bytes().all(|c| c.is_ascii_digit()) {
        return NaiveDate::parse_from_str(value, "%y%m%d").ok();
    }
    ["%Y-%m-%d", "%Y%m%d", "%m-%d-%Y"]
        .into_iter()
        .find_map(|fmt| NaiveDate::parse_from_str(value, fmt).ok())
}

fn timestamp(day: NaiveDate, value: &str) -> Option<(NaiveDateTime, i128)> {
    let (time, fraction) = value
        .split_once('.')
        .map_or((value, None), |(t, frac)| (t, Some(frac)));
    let (h, m, s, unit) = if time.contains(':') {
        let mut parts = time.split(':');
        let h = parts.next()?;
        let m = parts.next()?;
        let s = parts.next();
        if parts.next().is_some() {
            return None;
        }
        (
            h,
            m,
            s.unwrap_or("0"),
            if s.is_some() { 1000 } else { 60_000 },
        )
    } else if time.bytes().all(|c| c.is_ascii_digit()) {
        match time.len() {
            1 | 2 => (time, "0", "0", 3_600_000),
            4 => (&time[..2], &time[2..], "0", 60_000),
            6 => (&time[..2], &time[2..4], &time[4..], 1000),
            _ => return None,
        }
    } else {
        return None;
    };
    let (ms, precision) = match fraction {
        Some(f)
            if unit == 1000
                && (1..=3).contains(&f.len())
                && f.bytes().all(|c| c.is_ascii_digit()) =>
        {
            let p = 10u32.pow(3 - f.len() as u32);
            (f.parse::<u32>().ok()? * p, i128::from(p))
        }
        Some(_) => return None,
        None => (0, unit),
    };
    Some((
        day.and_hms_milli_opt(h.parse().ok()?, m.parse().ok()?, s.parse().ok()?, ms)?,
        precision,
    ))
}

fn bytes(text: &str, metric: bool) -> Option<(i128, i128)> {
    // Named Windows size ranges use inclusive upper bounds, even at a
    // power of two. An empty file is never part of the "tiny" bucket.
    const KIB: i128 = 1024;
    const MIB: i128 = 1024 * KIB;
    match text {
        "empty" => return Some((0, 0)),
        "tiny" => return Some((1, 10 * KIB)),
        "small" => return Some((10 * KIB + 1, 100 * KIB)),
        "medium" => return Some((100 * KIB + 1, MIB)),
        "large" => return Some((MIB + 1, 16 * MIB)),
        "huge" => return Some((16 * MIB + 1, 128 * MIB)),
        "gigantic" => return Some((128 * MIB + 1, i128::from(u64::MAX))),
        _ => {}
    }
    let number = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let power = match &text[number.len()..] {
        "" | "b" | "bytes" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        "p" | "pb" | "pib" => 5,
        "e" | "eb" | "eib" => 6,
        _ => return None,
    };
    let base: i128 = if metric && !text.ends_with("ib") {
        1000
    } else {
        1024
    };
    let unit = base.pow(power);
    let (n, d) = if let Some((int, frac)) = number.split_once('.') {
        if frac.is_empty() || frac.len() > 12 {
            return None;
        }
        (
            format!("{int}{frac}").parse::<u64>().ok()?,
            10i128.pow(frac.len() as u32),
        )
    } else {
        (number.parse::<u64>().ok()?, 1)
    };
    let value = i128::from(n) * unit / d;
    (value <= i128::from(u64::MAX)).then_some((value, value + (unit / d).max(1) - 1))
}

pub(super) struct Range {
    lower: i128,
    upper: i128,
    invert: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scalar {
    Size,
    MetricSize,
    Length,
    Depth,
    Modified,
}

impl Range {
    pub fn parse(value: &str, scalar: Scalar, clock: Clock) -> Result<Self> {
        let value = value.to_ascii_lowercase();
        let text = value.trim();
        let active = ["!=", "<=", ">=", "==", "<", ">", "=", "!"]
            .into_iter()
            .find(|op| text.starts_with(op))
            .unwrap_or("");
        let text = &text[active.len()..];
        let bound = |arg: &str| {
            match scalar {
                Scalar::Size | Scalar::MetricSize => bytes(arg, scalar == Scalar::MetricSize),
                Scalar::Length | Scalar::Depth => arg
                    .parse::<u32>()
                    .ok()
                    .map(|n| (i128::from(n), i128::from(n))),
                Scalar::Modified => clock.dates(arg),
            }
            .ok_or(INVALID)
        };
        let pair = text.split_once("..").or_else(|| {
            (scalar != Scalar::Modified)
                .then(|| text.split_once('-'))
                .flatten()
        });
        let (lower, upper) = if let Some((left, right)) = pair {
            if !matches!(active, "" | "!") || left.is_empty() && right.is_empty() {
                return Err(INVALID);
            }
            let lower = if left.is_empty() {
                i128::MIN
            } else {
                bound(left)?.0
            };
            let upper = if right.is_empty() {
                i128::MAX
            } else {
                let (exact, last) = bound(right)?;
                if scalar == Scalar::Modified {
                    last
                } else {
                    exact
                }
            };
            (lower, upper)
        } else {
            let (first, last) = bound(text)?;
            let end = if scalar == Scalar::Modified {
                last
            } else {
                first
            };
            match active {
                ">=" => (first, i128::MAX),
                ">" => (end + 1, i128::MAX),
                "<=" => (i128::MIN, end),
                "<" => (i128::MIN, first - 1),
                "==" | "=" | "!=" => (first, end),
                _ => (first, last),
            }
        };
        if lower > upper {
            return Err(INVALID);
        }
        Ok(Self {
            lower,
            upper,
            invert: matches!(active, "!" | "!="),
        })
    }
    pub fn contains(&self, n: i128) -> bool {
        self.invert != (self.lower..=self.upper).contains(&n)
    }
}
