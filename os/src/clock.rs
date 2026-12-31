//! The system's time of day and date, as SystemUI's bar and the home screen's clock tile show them.
use alloc::format;
use alloc::string::String;
use metallium_programs::ticks;

/// The time of day (hours, minutes) and, when the system knows the date, the date (year, month 1-12, day, weekday 0 = Sunday): from the wall clock (UTC), or the
/// time since boot when it has none.
pub fn now() -> ((i64, i64), Option<(i64, u32, u32, u32)>) {
    match metallium_programs::time::SystemTime::now().map(|t| t.unix_secs() as i64) {
        Some(s) => {
            let days = s.div_euclid(86_400);
            let secs = s.rem_euclid(86_400);
            // (days since 1970-01-01 to a civil date: Howard Hinnant's algorithm)
            let z = days + 719_468;
            let era = z.div_euclid(146_097);
            let doe = z - era * 146_097;
            let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
            let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
            let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
            let wd = (days + 4).rem_euclid(7) as u32;
            ((secs / 3600, secs / 60 % 60), Some((y, m, d, wd)))
        }
        None => {
            let s = (ticks() / 100) as i64;
            (((s / 3600) % 24, (s / 60) % 60), None)
        }
    }
}

pub fn date_text(d: (i64, u32, u32, u32)) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    // (the day before the month, as Settings writes a date)
    format!("{}, {} {}", DAYS[d.3 as usize % 7], d.2, MONTHS[(d.1 as usize + 11) % 12])
}
