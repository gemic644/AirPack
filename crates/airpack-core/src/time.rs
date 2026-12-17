//! Wall-clock dates and conversions between instants and calendar fields.

use std::time::{Duration, SystemTime};

/// A date and time on the wall clock, without a time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Civil {
    /// Year on the proleptic Gregorian calendar.
    pub year: i32,
    /// Month, 1 to 12.
    pub month: u32,
    /// Day of the month, 1 to 31.
    pub day: u32,
    /// Hour, 0 to 23.
    pub hour: u32,
    /// Minute, 0 to 59.
    pub minute: u32,
    /// Second, 0 to 59.
    pub second: u32,
}

impl Civil {
    /// The UTC wall clock at `secs` seconds since the Unix epoch (negative for before 1970).
    pub fn from_unix(secs: i64) -> Civil {
        let days = i128::from(secs.div_euclid(86_400));
        let time = secs.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        // Dates beyond the i32 year range cannot be represented in `Civil`; clamp them rather
        // than overflowing, since archive and file metadata can contain extreme values.
        let year = match i32::try_from(year) {
            Ok(year) => year,
            Err(_) if year < 0 => i32::MIN,
            Err(_) => i32::MAX,
        };
        Civil {
            year,
            month,
            day,
            hour: time / 3600,
            minute: (time / 60) % 60,
            second: time % 60,
        }
    }

    /// `secs` since the Unix epoch, reading the fields as if they were UTC.
    pub fn to_unix(self) -> i64 {
        let days = days_from_civil(
            i128::from(self.year),
            i128::from(self.month),
            i128::from(self.day),
        );
        let secs = days * 86_400
            + i128::from(self.hour) * 3600
            + i128::from(self.minute) * 60
            + i128::from(self.second);
        secs.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// The wall clock in the machine's time zone at that instant. Falls back to UTC if the
    /// system cannot say.
    pub fn local(secs: i64) -> Civil {
        local_at(secs)
    }
}

/// Days from 1970-01-01 to a civil date on the proleptic Gregorian calendar.
fn days_from_civil(year: i128, month: i128, day: i128) -> i128 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9).rem_euclid(12);
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date of a day count from 1970-01-01.
fn civil_from_days(days: i128) -> (i128, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year + i128::from(month <= 2);
    (year, month as u32, day as u32)
}

#[cfg(unix)]
fn local_at(secs: i64) -> Civil {
    // `time_t` is narrower than i64 on 32-bit Unix targets, so the conversion can fail there.
    #[allow(clippy::useless_conversion)]
    let time: libc::time_t = match secs.try_into() {
        Ok(time) => time,
        Err(_) => return Civil::from_unix(secs),
    };
    let mut fields: Option<Civil> = None;
    // SAFETY: `time` is a valid `time_t`, `localtime_r` writes the broken-down time into the
    // caller-provided `struct tm` and returns null on failure, and the fields are read only
    // after a non-null return. `MaybeUninit::zeroed` is valid for a C struct of integers and
    // null pointers.
    unsafe {
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        if !libc::localtime_r(&time, tm.as_mut_ptr()).is_null() {
            let tm = tm.assume_init();
            fields = (|| {
                Some(Civil {
                    year: tm.tm_year.checked_add(1900)?,
                    month: u32::try_from(tm.tm_mon.checked_add(1)?).ok()?,
                    day: u32::try_from(tm.tm_mday).ok()?,
                    hour: u32::try_from(tm.tm_hour).ok()?,
                    minute: u32::try_from(tm.tm_min).ok()?,
                    second: u32::try_from(tm.tm_sec).ok()?,
                })
            })();
        }
    }
    fields.unwrap_or_else(|| Civil::from_unix(secs))
}

#[cfg(windows)]
fn local_at(secs: i64) -> Civil {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

    // A FILETIME counts 100 ns intervals since 1601-01-01 UTC.
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    let Some(ticks) = secs
        .checked_add(EPOCH_DIFF_SECS)
        .and_then(|secs| u64::try_from(secs).ok())
        .and_then(|secs| secs.checked_mul(10_000_000))
    else {
        return Civil::from_unix(secs);
    };
    let mut fields: Option<Civil> = None;
    // SAFETY: `ticks` is split into the two u32 fields of a well-formed FILETIME; both
    // SYSTEMTIME outputs are MaybeUninit::zeroed buffers that the API calls fill on success
    // and that are only read after both calls return nonzero. A null TIME_ZONE_INFORMATION
    // pointer asks SystemTimeToTzSpecificLocalTime to use the current system time zone, as
    // its documentation allows.
    unsafe {
        let ft = FILETIME {
            dwLowDateTime: (ticks & u64::from(u32::MAX)) as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = std::mem::MaybeUninit::<SYSTEMTIME>::zeroed();
        let mut local = std::mem::MaybeUninit::<SYSTEMTIME>::zeroed();
        if FileTimeToSystemTime(&ft, utc.as_mut_ptr()) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), utc.as_ptr(), local.as_mut_ptr())
                != 0
        {
            let local = local.assume_init();
            fields = Some(Civil {
                year: i32::from(local.wYear),
                month: u32::from(local.wMonth),
                day: u32::from(local.wDay),
                hour: u32::from(local.wHour),
                minute: u32::from(local.wMinute),
                second: u32::from(local.wSecond),
            });
        }
    }
    fields.unwrap_or_else(|| Civil::from_unix(secs))
}

#[cfg(not(any(unix, windows)))]
fn local_at(secs: i64) -> Civil {
    Civil::from_unix(secs)
}

/// Whole seconds since the Unix epoch; None when `t` cannot be represented as `i64` seconds.
///
/// Instants before the epoch are negative. A sub-second instant is rounded down to the whole
/// second, matching how the fields store whole seconds.
pub fn unix_seconds(t: SystemTime) -> Option<i64> {
    if let Ok(elapsed) = t.duration_since(SystemTime::UNIX_EPOCH) {
        return i64::try_from(elapsed.as_secs()).ok();
    }
    let before = SystemTime::UNIX_EPOCH.duration_since(t).ok()?;
    let secs = i64::try_from(before.as_secs()).ok()?;
    if before.subsec_nanos() == 0 {
        secs.checked_neg()
    } else {
        secs.checked_neg()?.checked_sub(1)
    }
}

/// `t` as a wall clock: in the machine's zone when `zone_known`, otherwise exactly the stored
/// fields. None when `t` cannot be represented.
pub fn civil(t: SystemTime, zone_known: bool) -> Option<Civil> {
    let secs = unix_seconds(t)?;
    Some(if zone_known {
        Civil::local(secs)
    } else {
        Civil::from_unix(secs)
    })
}

/// A `SystemTime` from whole seconds and nanoseconds since the Unix epoch.
pub(crate) fn from_unix_parts(secs: i64, nanos: u32) -> Option<SystemTime> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    if secs >= 0 {
        let secs = u64::try_from(secs).ok()?;
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
    } else {
        // For negative seconds the nanosecond part still counts forward from the whole second,
        // e.g. (-1, 500_000_000) is half a second before the epoch.
        let whole = SystemTime::UNIX_EPOCH.checked_sub(Duration::new(secs.unsigned_abs(), 0))?;
        whole.checked_add(Duration::new(0, nanos))
    }
}

/// A `SystemTime` from a Windows FILETIME (100 ns intervals since 1601-01-01 UTC).
pub(crate) fn from_filetime(ft: u64) -> Option<SystemTime> {
    const TICKS_PER_SEC: u64 = 10_000_000;
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    let whole = i64::try_from(ft / TICKS_PER_SEC).ok()?;
    let secs = whole.checked_sub(EPOCH_DIFF_SECS)?;
    let nanos = u32::try_from((ft % TICKS_PER_SEC).checked_mul(100)?).ok()?;
    from_unix_parts(secs, nanos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Civil {
        Civil {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
    }

    #[test]
    fn from_unix_known_values() {
        assert_eq!(Civil::from_unix(0), date(1970, 1, 1, 0, 0, 0));
        assert_eq!(Civil::from_unix(951_782_400), date(2000, 2, 29, 0, 0, 0));
        assert_eq!(Civil::from_unix(1_709_164_800), date(2024, 2, 29, 0, 0, 0));
        assert_eq!(Civil::from_unix(4_102_444_800), date(2100, 1, 1, 0, 0, 0));
        assert_eq!(Civil::from_unix(-1), date(1969, 12, 31, 23, 59, 59));
        // 1900 is not a leap year on the Gregorian calendar.
        assert_eq!(Civil::from_unix(-2_203_891_200), date(1900, 3, 1, 0, 0, 0));
        assert_eq!(date(1900, 3, 1, 0, 0, 0).to_unix(), -2_203_891_200);
    }

    #[test]
    fn to_unix_inverts_from_unix() {
        for secs in [
            -62_135_596_800i64,
            -2_208_988_800,
            -1_000_000_001,
            -86_401,
            -86_400,
            -1,
            0,
            1,
            951_782_399,
            951_782_400,
            951_782_401,
            1_709_164_800,
            2_147_483_647,
            4_102_444_800,
            253_402_300_799,
        ] {
            assert_eq!(Civil::from_unix(secs).to_unix(), secs, "secs {secs}");
        }
        let mut secs = -2_000_000_000i64;
        while secs <= 4_200_000_000 {
            assert_eq!(Civil::from_unix(secs).to_unix(), secs, "secs {secs}");
            secs += 99_991_003;
        }
        assert_eq!(date(2000, 2, 29, 0, 0, 0).to_unix(), 951_782_400);
        assert_eq!(date(2024, 2, 29, 0, 0, 0).to_unix(), 1_709_164_800);
        // Dates outside i32 years clamp instead of overflowing.
        let _ = Civil::from_unix(i64::MIN).to_unix();
        let _ = Civil::from_unix(i64::MAX).to_unix();
    }

    #[test]
    fn unix_and_civil_at_the_epoch() {
        assert_eq!(unix_seconds(SystemTime::UNIX_EPOCH), Some(0));
        let before = SystemTime::UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .expect("one second before the epoch is representable");
        assert_eq!(unix_seconds(before), Some(-1));
        assert_eq!(
            civil(SystemTime::UNIX_EPOCH, false),
            Some(date(1970, 1, 1, 0, 0, 0))
        );
        assert_eq!(civil(SystemTime::UNIX_EPOCH, true), Some(Civil::local(0)));
        assert_eq!(civil(before, false), Some(date(1969, 12, 31, 23, 59, 59)));
        assert_eq!(civil(before, true), Some(Civil::local(-1)));

        let earlier = SystemTime::UNIX_EPOCH
            .checked_sub(Duration::from_secs(2_208_988_800))
            .expect("1900 is representable");
        assert_eq!(unix_seconds(earlier), Some(-2_208_988_800));
        assert_eq!(civil(earlier, false), Some(date(1900, 1, 1, 0, 0, 0)));

        let half = SystemTime::UNIX_EPOCH
            .checked_sub(Duration::from_millis(500))
            .expect("half a second before the epoch is representable");
        assert_eq!(unix_seconds(half), Some(-1));
    }

    #[test]
    fn local_offsets_are_sane() {
        for secs in [951_782_400i64, 1_709_164_800, 2_147_483_647, 4_102_444_800] {
            let offset = Civil::local(secs).to_unix() - secs;
            assert!(offset.abs() <= 16 * 3600, "secs {secs}: offset {offset}");
            assert_eq!(offset % 60, 0, "secs {secs}: offset {offset}");
        }
    }
}
