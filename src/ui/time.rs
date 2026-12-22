//! Local wall-clock times.

use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::strings;

/// `14:32` for a time of the day of `now`, else the date.
pub fn label(time: &SYSTEMTIME, now: &SYSTEMTIME) -> String {
    let day = |t: &SYSTEMTIME| (t.wYear, t.wMonth, t.wDay);
    if day(time) == day(now) { format!("{:02}:{:02}", time.wHour, time.wMinute) } else { strings::short_date(time.wDay, time.wMonth) }
}

/// `time` in the time zone of Windows.
pub fn local(time: SystemTime) -> SYSTEMTIME {
    const TICKS_1601_TO_1970: u64 = 116_444_736_000_000_000;
    let ticks = time.duration_since(UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as u64) + TICKS_1601_TO_1970;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // Neither can fail for a time between 1970 and the year 30827.
    let _ = unsafe { FileTimeToSystemTime(&file_time, &mut utc).and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut local)) };
    local
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::SystemInformation::GetLocalTime;

    fn at(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            ..Default::default()
        }
    }

    #[test]
    fn today_shows_the_time_and_another_day_the_date() {
        let now = at(2026, 12, 22, 14, 40);
        assert_eq!(label(&at(2026, 12, 22, 9, 5), &now), "09:05");
        assert_eq!(label(&at(2026, 12, 22, 0, 0), &now), "00:00");
        for other in [at(2026, 12, 21, 23, 59), at(2026, 11, 22, 14, 40), at(2025, 12, 22, 14, 40)] {
            let date = label(&other, &now);
            assert!(date.contains('/') && date.contains(&other.wDay.to_string()), "{date}");
        }
    }

    #[test]
    fn local_is_the_clock_of_windows() {
        // Twice around the call: the minute may end in between.
        let clock = || unsafe { GetLocalTime() };
        let key = |t: SYSTEMTIME| (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute);
        let (before, time, after) = (clock(), local(SystemTime::now()), clock());
        assert!(key(before) <= key(time) && key(time) <= key(after));
    }
}
