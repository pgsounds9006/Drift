//! Windows display language and regional formats are independent user preferences.
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Local, Timelike};
use windows::{
    Win32::{Foundation::SYSTEMTIME, Globalization::*},
    core::{PCWSTR, PWSTR},
};

pub fn display_language() -> Option<String> {
    let mut count = 0;
    let mut length = 0;
    // SAFETY: the first call measures the MULTI_SZ buffer, the second fills it.
    unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut length) }
        .ok()?;
    let mut buffer = vec![0; length as usize];
    unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut length,
        )
    }
    .ok()?;
    let end = buffer.iter().position(|&unit| unit == 0)?;
    String::from_utf16(&buffer[..end]).ok()
}

pub fn date_time(unix_ms: i64) -> Option<String> {
    format_date(unix_ms, true)
}

pub fn date_only(unix_ms: i64) -> Option<String> {
    format_date(unix_ms, false)
}

// Size for both regional day periods, even when the directory sample contains
// only single-digit hours. Keep the user's date order, separators and clock.
pub fn date_time_samples() -> impl Iterator<Item = String> {
    use chrono::TimeZone;
    [11, 23].into_iter().filter_map(|hour| {
        let local = Local.with_ymd_and_hms(2026, 12, 28, hour, 58, 0).single()?;
        date_time(local.timestamp_millis())
    })
}

fn format_date(unix_ms: i64, include_time: bool) -> Option<String> {
    let local = DateTime::from_timestamp_millis(unix_ms)?.with_timezone(&Local);
    let time = SYSTEMTIME {
        wYear: local.year().try_into().ok()?,
        wMonth: local.month() as u16,
        wDayOfWeek: local.weekday().num_days_from_sunday() as u16,
        wDay: local.day() as u16,
        wHour: local.hour() as u16,
        wMinute: local.minute() as u16,
        wSecond: local.second() as u16,
        wMilliseconds: 0,
    };
    let mut date = [0; 128];
    let mut clock = [0; 128];
    // SAFETY: all buffers remain valid throughout the calls. Null selects the user region.
    let date_len = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            DATE_SHORTDATE,
            Some(&time),
            PCWSTR::null(),
            Some(&mut date),
            PCWSTR::null(),
        )
    };
    if !include_time {
        return Some(if date_len > 1 {
            String::from_utf16_lossy(&date[..date_len as usize - 1])
        } else {
            local.format("%Y-%m-%d").to_string()
        });
    }
    let clock_len = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            Some(&time),
            PCWSTR::null(),
            Some(&mut clock),
        )
    };
    if date_len <= 1 || clock_len <= 1 {
        return Some(local.format("%Y-%m-%d %H:%M").to_string());
    }
    let mut result = String::from_utf16_lossy(&date[..date_len as usize - 1]);
    result.push(' ');
    result.extend(
        char::decode_utf16(clock[..clock_len as usize - 1].iter().copied())
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
    );
    Some(result)
}

struct Numbers {
    decimal: Vec<u16>,
    thousands: Vec<u16>,
    grouping: u32,
    leading_zero: u32,
    negative_order: u32,
    percent: String,
    positive_percent: u32,
}

static NUMBERS: LazyLock<Numbers> = LazyLock::new(|| {
    let grouping = setting(LOCALE_SGROUPING, "3;0");
    let grouping = if let Some(grouping) = grouping.strip_suffix(";0") {
        grouping.replace(';', "")
    } else if grouping == "0" {
        grouping
    } else {
        grouping.replace(';', "") + "0"
    };
    Numbers {
        decimal: wide(&setting(LOCALE_SDECIMAL, ".")),
        thousands: wide(&setting(LOCALE_STHOUSAND, ",")),
        grouping: grouping.parse().unwrap_or(3),
        leading_zero: setting(LOCALE_ILZERO, "1").parse().unwrap_or(1),
        negative_order: setting(LOCALE_INEGNUMBER, "1").parse().unwrap_or(1),
        percent: setting(LOCALE_SPERCENT, "%"),
        positive_percent: setting(LOCALE_IPOSITIVEPERCENT, "1").parse().unwrap_or(1),
    }
});

fn setting(id: u32, fallback: &str) -> String {
    let mut buffer = [0; 128];
    // SAFETY: the slice is the writable buffer, and null selects the user region.
    let len = unsafe { GetLocaleInfoEx(PCWSTR::null(), id, Some(&mut buffer)) };
    if len == 0 {
        return fallback.to_owned();
    }
    String::from_utf16_lossy(&buffer[..len as usize - 1])
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn number(ascii: &str, grouping: bool) -> String {
    let settings = &*NUMBERS;
    let format = NUMBERFMTW {
        NumDigits: ascii
            .split_once('.')
            .map_or(0, |(_, fraction)| fraction.len() as u32),
        LeadingZero: settings.leading_zero,
        Grouping: if grouping { settings.grouping } else { 0 },
        lpDecimalSep: PWSTR(settings.decimal.as_ptr().cast_mut()),
        lpThousandSep: PWSTR(settings.thousands.as_ptr().cast_mut()),
        NegativeOrder: settings.negative_order,
    };
    let digits = wide(ascii);
    let mut buffer = [0; 128];
    // SAFETY: the API reads the NUL-terminated input and format strings and writes the result buffer.
    let len = unsafe {
        GetNumberFormatEx(
            PCWSTR::null(),
            0,
            PCWSTR(digits.as_ptr()),
            Some(&format),
            Some(&mut buffer),
        )
    };
    if len == 0 {
        return ascii.to_owned();
    }
    String::from_utf16_lossy(&buffer[..len as usize - 1])
}

pub fn percent(value: impl std::fmt::Display) -> String {
    let value = number(&value.to_string(), false);
    let symbol = &NUMBERS.percent;
    match NUMBERS.positive_percent {
        0 => format!("{value} {symbol}"),
        2 => format!("{symbol}{value}"),
        3 => format!("{symbol} {value}"),
        _ => format!("{value}{symbol}"),
    }
}
