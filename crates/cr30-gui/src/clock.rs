//! The computer's local time, for "finishes around 7:17 PM".
//!
//! The operating system owns the time zone and its daylight saving rules, so
//! each moment is converted by asking it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A moment on the local wall clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Local {
    pub year: i32,
    /// 1..=12
    pub month: u32,
    /// 1..=31
    pub day: u32,
    /// 0..=23
    pub hour: u32,
    pub minute: u32,
}

impl Local {
    /// "7:05 PM", "12:00 AM".
    pub fn clock(&self) -> String {
        let h = match self.hour % 12 {
            0 => 12,
            h => h,
        };
        let half = if self.hour < 12 { "AM" } else { "PM" };
        format!("{h}:{:02} {half}", self.minute)
    }

    pub fn same_day(&self, other: &Local) -> bool {
        (self.year, self.month, self.day) == (other.year, other.month, other.day)
    }
}

/// The local time now, and `secs` from now.
pub(crate) fn now_and_after(secs: f64) -> (Local, Local) {
    let now = SystemTime::now();
    // A print is never this long; the cap keeps a broken estimate from overflowing.
    let ahead = Duration::from_secs(secs.clamp(0.0, 1e9) as u64);
    (local(unix(now)), local(unix(now + ahead)))
}

/// Whole seconds since 1970 (UTC).
fn unix(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(windows)]
fn local(unix: i64) -> Local {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeParts {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToSystemTime(file: *const FileTime, system: *mut SystemTimeParts) -> i32;
        fn SystemTimeToTzSpecificLocalTime(zone: *const core::ffi::c_void, utc: *const SystemTimeParts, local: *mut SystemTimeParts) -> i32;
    }
    // Windows counts 100 ns steps from 1601.
    let ticks = (unix + 11_644_473_600) as u64 * 10_000_000;
    let file = FileTime { low: ticks as u32, high: (ticks >> 32) as u32 };
    let mut utc = SystemTimeParts::default();
    let mut here = SystemTimeParts::default();
    // SAFETY: both calls only read and write the structs passed, which match
    // the Windows definitions; a null zone means the computer's own.
    let ok = unsafe {
        FileTimeToSystemTime(&file, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut here) != 0
    };
    let t = if ok { here } else { utc };
    Local { year: t.year.into(), month: t.month.into(), day: t.day.into(), hour: t.hour.into(), minute: t.minute.into() }
}

#[cfg(unix)]
fn local(unix: i64) -> Local {
    use core::ffi::{c_char, c_int, c_long};
    /// `struct tm` as glibc, musl, macOS and the BSDs lay it out.
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }
    extern "C" {
        fn localtime_r(time: *const c_long, out: *mut Tm) -> *mut Tm;
    }
    let time = unix as c_long;
    // SAFETY: `Tm` is plain data that may be all zeros, and localtime_r only
    // reads `time` and writes `tm`.
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !localtime_r(&time, &mut tm).is_null() };
    if !ok {
        return Local { year: 1970, month: 1, day: 1, hour: 0, minute: 0 };
    }
    Local { year: tm.year + 1900, month: tm.mon as u32 + 1, day: tm.mday as u32, hour: tm.hour as u32, minute: tm.min as u32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> Local {
        Local { year: 2026, month: 12, day: 30, hour, minute }
    }

    #[test]
    fn twelve_hour_clock() {
        assert_eq!(at(0, 0).clock(), "12:00 AM");
        assert_eq!(at(0, 5).clock(), "12:05 AM");
        assert_eq!(at(9, 30).clock(), "9:30 AM");
        assert_eq!(at(12, 0).clock(), "12:00 PM");
        assert_eq!(at(19, 17).clock(), "7:17 PM");
        assert_eq!(at(23, 59).clock(), "11:59 PM");
    }

    #[test]
    fn local_time_is_a_zone_away_from_utc() {
        // 2026-07-01 12:34 UTC: whatever the zone, the minutes differ from UTC
        // by a multiple of 15, and the date is June 30 to July 2.
        let t = local(1_782_909_240);
        assert_eq!(t.year, 2026);
        assert!((t.month == 6 && t.day == 30) || (t.month == 7 && t.day <= 2), "{t:?}");
        assert_eq!((t.minute + 60 - 34) % 15, 0, "{t:?}");
    }

    #[test]
    fn later_is_later() {
        let (now, later) = now_and_after(3.0 * 86_400.0);
        assert!(!now.same_day(&later));
        let (now, same) = now_and_after(0.0);
        assert_eq!(now, same);
        now_and_after(f64::MAX);
    }
}
