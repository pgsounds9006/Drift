//! The wall clock owns scheduled reconciliation. Filesystem changes do
//! not move its anchor. Only the owner queues work, once per registration.
use super::{Location, Schedule};
use chrono::{DateTime, Local, TimeDelta, TimeZone};

pub(super) fn automatic(loc: &Location) -> bool {
    let refresh = loc.refresh.as_ref().expect("validated policy");
    refresh.watch_changes || !matches!(refresh.schedule, Some(Schedule::NoSchedule(_)))
}

pub(super) fn next(loc: &Location, from: i64) -> Option<i64> {
    let schedule = loc.refresh.as_ref()?.schedule.as_ref()?;
    match schedule {
        Schedule::NoSchedule(_) => None,
        Schedule::IntervalMinutes(minutes) => from.checked_add(i64::from(*minutes) * 60_000),
        Schedule::DailyLocalMinute(minute) => daily(
            DateTime::from_timestamp_millis(from)?.with_timezone(&Local),
            *minute,
        ),
    }
}

fn daily<Tz: TimeZone>(from: DateTime<Tz>, minute: u32) -> Option<i64> {
    let zone = from.timezone();
    let day = from.date_naive();
    for next in [day, day.succ_opt()?] {
        let mut slot = next.and_hms_opt(minute / 60, minute % 60, 0)?;
        // A civil minute can be absent or appear twice at a clock change.
        // Pick the first occurrence, never the second for the same day.
        while slot.date() == next {
            if let Some(time) = zone.from_local_datetime(&slot).earliest() {
                if time > from {
                    return Some(time.timestamp_millis());
                }
                break;
            }
            slot = slot.checked_add_signed(TimeDelta::minutes(1))?;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    #[test]
    fn daily_uses_the_next_occurrence_including_midnight() {
        let anchor = Utc.with_ymd_and_hms(2026, 12, 31, 0, 0, 0).unwrap();
        let stamp = anchor.timestamp_millis();
        assert_eq!(daily(anchor, 0), Some(stamp + 86_400_000));
        assert_eq!(daily(anchor, 180), Some(stamp + 10_800_000));
        assert_eq!(daily(anchor, 1440), None);
    }
}
