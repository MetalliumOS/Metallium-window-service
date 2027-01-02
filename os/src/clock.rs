//! The system's time of day and date, as SystemUI's bar and the home screen's clock tile show them.
use alloc::string::String;
use metallium_programs::ticks;

/// The time of day (hours, minutes) and, when the system knows the date, the date (year, month 1-12, day, weekday 0 = Sunday): from the wall clock, in the
/// time zone this program was last told of (`metallium_window::clock::set_zone`), or the time since boot when there is no wall clock.
pub fn now() -> ((i64, i64), Option<(i64, u32, u32, u32)>) {
    match metallium_programs::time::SystemTime::now().map(|t| t.unix_secs() as i64) {
        Some(s) => {
            let (time, date) = metallium_window::clock::civil(metallium_window::clock::local(s));
            (time, Some(date))
        }
        None => {
            let s = (ticks() / 100) as i64;
            (((s / 3600) % 24, (s / 60) % 60), None)
        }
    }
}

pub fn date_text(d: (i64, u32, u32, u32)) -> String {
    metallium_window::clock::date_text(d)
}
