//! The time in large figures, and the date in words: what the home screen's clock tile and the lock screen's cover show.

use crate::lang::tr;
use crate::clockfont::{CAP, GLYPHS};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};
use metallium_draw::CommandList;

fn glyph(c: char) -> &'static (i32, &'static [(i16, i16)]) {
    &GLYPHS[c.to_digit(10).map_or(10, |d| d as usize)]
}

/// How wide [`figures`] draws `text` with figures `h` high.
pub fn figures_width(text: &str, h: i32) -> i32 {
    let units: i32 = text.chars().map(|c| glyph(c).0).sum();
    (units as i64 * h as i64 / CAP as i64) as i32
}

/// `text` (digits and colons) in Creato Display, its figures `h` pixels high, their top left at (x, y). Larger than the largest text face, so drawn from the
/// font's outlines.
pub fn figures(l: &mut CommandList, x: i32, y: i32, h: i32, text: &str, color: u32) {
    // (in 16ths of a pixel)
    let at = |u: i32| (u as i64 * h as i64 * 16 / CAP as i64) as i32;
    let (mut pen, base) = (x * 16, (y + h) * 16);
    let mut pts = Vec::new();
    for c in text.chars() {
        let (advance, outline) = glyph(c);
        pts.clear();
        pts.extend(outline.iter().map(|&(gx, gy)| (pen + at(gx as i32), base - at(gy as i32))));
        let _ = l.poly(&pts, color, 255);
        pen += at(*advance);
    }
}

// ---- time zones ----------------------------------------------------------------------------------------------------------------------------------
//
// The machine's clock tells UTC. What a user reads is that moved by the zone chosen in Settings > Date & time, which the window service keeps for the whole
// machine (`op::TIME_ZONE`): a program with windows is told it as it is told the system's look (`os::app` takes it from there), and `local` applies it.

/// When a zone puts its clocks an hour forward.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dst {
    Never,
    /// From the last Sunday of March to the last Sunday of October, at 01:00 UTC.
    Europe,
    /// From the second Sunday of March to the first Sunday of November, at 02:00 local time.
    NorthAmerica,
    /// From the first Sunday of October to the first Sunday of April (the south-east of Australia).
    Australia,
    /// From the last Sunday of September to the first Sunday of April.
    NewZealand,
}

/// A zone: its number (kept by the machine: never reused for another), the places it is named by, how far its clocks are ahead of UTC (minutes, outside
/// summer time) and its summer time.
#[derive(Clone, Copy, Debug)]
pub struct Zone {
    pub id: u16,
    pub name: &'static str,
    ahead: i16,
    dst: Dst,
}

macro_rules! zones {
    ($(($id:literal, $name:literal, $ahead:literal, $dst:ident)),* $(,)?) => { &[$(Zone { id: $id, name: $name, ahead: $ahead, dst: Dst::$dst }),*] };
}

/// The zones there are to choose from, from west to east. `0` (UTC) is what a machine has until one is chosen.
pub const ZONES: &[Zone] = zones![
    (0, "UTC", 0, Never),
    (1, "Honolulu", -600, Never),
    (2, "Anchorage", -540, NorthAmerica),
    (3, "Los Angeles, Vancouver", -480, NorthAmerica),
    (4, "Phoenix", -420, Never),
    (5, "Denver", -420, NorthAmerica),
    (6, "Mexico City", -360, Never),
    (7, "Chicago", -360, NorthAmerica),
    (8, "Bogota, Lima", -300, Never),
    (9, "New York, Toronto", -300, NorthAmerica),
    (10, "Caracas", -240, Never),
    (11, "Halifax", -240, NorthAmerica),
    (12, "Sao Paulo, Buenos Aires", -180, Never),
    (13, "Azores", -60, Europe),
    (14, "Reykjavik, Accra", 0, Never),
    (15, "London, Dublin, Lisbon", 0, Europe),
    (16, "Lagos, Algiers", 60, Never),
    (17, "Amsterdam, Berlin, Paris", 60, Europe),
    (18, "Athens, Helsinki, Kyiv", 120, Europe),
    (19, "Johannesburg", 120, Never),
    (20, "Istanbul, Moscow", 180, Never),
    (21, "Riyadh, Nairobi", 180, Never),
    (22, "Tehran", 210, Never),
    (23, "Dubai", 240, Never),
    (24, "Karachi", 300, Never),
    (25, "India", 330, Never),
    (26, "Kathmandu", 345, Never),
    (27, "Dhaka", 360, Never),
    (28, "Bangkok, Jakarta", 420, Never),
    (29, "Beijing, Singapore, Perth", 480, Never),
    (30, "Tokyo, Seoul", 540, Never),
    (31, "Darwin", 570, Never),
    (32, "Adelaide", 570, Australia),
    (33, "Brisbane", 600, Never),
    (34, "Sydney, Melbourne", 600, Australia),
    (35, "Auckland", 720, NewZealand),
];

/// The zone numbered `id` (UTC for a number there is none for).
pub fn zone(id: u16) -> &'static Zone {
    ZONES.iter().find(|z| z.id == id).unwrap_or(&ZONES[0])
}

/// Days since 1970-01-01 of a civil date (H. Hinnant's algorithm).
fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Midnight UTC of the `n`th Sunday of a month (from 1), and of its last one.
fn sunday(y: i64, m: u32, n: i64) -> i64 {
    let first = days(y, m, 1);
    // (1970-01-01 was a Thursday: day 3 after a Sunday is day 0)
    (first + (7 - (first + 4).rem_euclid(7)) % 7 + 7 * (n - 1)) * 86_400
}

fn last_sunday(y: i64, m: u32) -> i64 {
    // (March, September and October have 31, 30 and 31 days)
    let last = days(y, m, if m == 9 { 30 } else { 31 });
    (last - (last + 4).rem_euclid(7)) * 86_400
}

/// The days of a month.
pub fn month_days(y: i64, m: u32) -> u32 {
    let next = if m == 12 { days(y + 1, 1, 1) } else { days(y, m + 1, 1) };
    (next - days(y, m, 1)) as u32
}

/// Seconds since 1970 (UTC) of a date and time as the clocks of the machine's zone show them. (An hour that summer time skips or shows twice is taken as one
/// of the two it can mean.)
pub fn from_local(y: i64, m: u32, d: u32, hh: u32, mm: u32) -> i64 {
    let shown = days(y, m, d) * 86_400 + hh as i64 * 3600 + mm as i64 * 60;
    let z = zone(zone_id());
    shown - z.offset_at(shown - z.offset_at(shown))
}

impl Zone {
    /// How far this zone's clocks are ahead of UTC at `utc` (seconds since 1970), in seconds.
    pub fn offset_at(&self, utc: i64) -> i64 {
        let std = self.ahead as i64 * 60;
        let y = civil(utc + std).1 .0;
        let summer = match self.dst {
            Dst::Never => false,
            Dst::Europe => utc >= last_sunday(y, 3) + 3600 && utc < last_sunday(y, 10) + 3600,
            // (02:00 by the clock then in force: standard time in March, summer time in November)
            Dst::NorthAmerica => utc >= sunday(y, 3, 2) + 7200 - std && utc < sunday(y, 11, 1) + 3600 - std,
            // (in the south summer spans the new year)
            Dst::Australia => utc >= sunday(y, 10, 1) + 7200 - std || utc < sunday(y, 4, 1) + 7200 - std,
            Dst::NewZealand => utc >= last_sunday(y, 9) + 7200 - std || utc < sunday(y, 4, 1) + 7200 - std,
        };
        std + if summer { 3600 } else { 0 }
    }

    /// The offset at `utc` in words: "UTC+01:00".
    pub fn label(&self, utc: i64) -> String {
        let o = self.offset_at(utc) / 60;
        format!("UTC{}{:02}:{:02}", if o < 0 { '-' } else { '+' }, o.abs() / 60, o.abs() % 60)
    }
}

/// The zone this program was last told of.
static ZONE: AtomicU16 = AtomicU16::new(0);

/// Take the machine's zone (`op::TIME_ZONE`'s answer).
pub fn set_zone(id: u16) {
    ZONE.store(id, Ordering::Relaxed);
}

pub fn zone_id() -> u16 {
    ZONE.load(Ordering::Relaxed)
}

/// `utc` (seconds since 1970) moved to the machine's zone: what [`civil`] then reads is the time and date the user's clocks show.
pub fn local(utc: i64) -> i64 {
    utc + zone(zone_id()).offset_at(utc)
}

/// The time of day (hours, minutes) and the date (year, month 1-12, day, weekday 0 = Sunday) at `secs` seconds since 1970 (UTC; give it [`local`]'s for
/// the user's).
pub fn civil(secs: i64) -> ((i64, i64), (i64, u32, u32, u32)) {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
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
    ((rest / 3600, rest / 60 % 60), (y, m, d, wd))
}

/// A date in words, in the system's language: the weekday, the day and the month.
pub fn date_text(d: (i64, u32, u32, u32)) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    // (the day before the month, as Settings writes a date)
    format!("{}, {} {}", tr(DAYS[d.3 as usize % 7]), d.2, tr(MONTHS[(d.1 as usize + 11) % 12]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_count_is_a_time_and_a_date() {
        // 2027-01-02 14:32:10 UTC, a Saturday
        let (time, date) = civil(1_798_900_330);
        assert_eq!((time, date), ((14, 32), (2027, 1, 2, 6)));
        assert_eq!(date_text(date), "Saturday, 2 January");
        assert_eq!(civil(0), ((0, 0), (1970, 1, 1, 4)));
    }

    #[test]
    fn summer_time_begins_and_ends_when_each_part_of_the_world_has_it() {
        let at = |y, m, d, h: i64, min: i64| days(y, m, d) * 86_400 + h * 3600 + min * 60;
        let hours = |id, t| zone(id).offset_at(t) / 60;
        assert_eq!((days(1970, 1, 1), days(2027, 1, 2) * 86_400), (0, 1_798_848_000));
        // Amsterdam: +1, +2 from 28 March 01:00 UTC to 31 October 01:00 UTC (2027)
        assert_eq!((hours(17, at(2027, 1, 2, 12, 0)), hours(17, at(2027, 7, 1, 12, 0))), (60, 120));
        assert_eq!((hours(17, at(2027, 3, 28, 0, 59)), hours(17, at(2027, 3, 28, 1, 0))), (60, 120));
        assert_eq!((hours(17, at(2027, 10, 31, 0, 59)), hours(17, at(2027, 10, 31, 1, 0))), (120, 60));
        // New York: -5, -4 from 14 March 07:00 UTC to 7 November 06:00 UTC
        assert_eq!((hours(9, at(2027, 3, 14, 6, 59)), hours(9, at(2027, 3, 14, 7, 0))), (-300, -240));
        assert_eq!((hours(9, at(2027, 11, 7, 5, 59)), hours(9, at(2027, 11, 7, 6, 0))), (-240, -300));
        // Sydney and Auckland: summer over the new year
        assert_eq!((hours(34, at(2027, 1, 15, 0, 0)), hours(34, at(2027, 7, 15, 0, 0))), (660, 600));
        assert_eq!((hours(35, at(2027, 9, 25, 13, 59)), hours(35, at(2027, 9, 25, 14, 0))), (720, 780));
        // a time typed in the zone is the same instant back
        set_zone(17);
        for (y, m, d, hh, mm) in [(2027, 1, 2, 0, 30), (2027, 7, 1, 23, 59), (2028, 2, 29, 12, 0)] {
            let t = from_local(y, m, d, hh, mm);
            assert_eq!(civil(local(t)).0, (hh as i64, mm as i64));
            assert_eq!((civil(local(t)).1 .0, civil(local(t)).1 .1, civil(local(t)).1 .2), (y, m, d));
        }
        set_zone(0);
        assert_eq!((month_days(2027, 2), month_days(2028, 2), month_days(2027, 12), month_days(2027, 4)), (28, 29, 31, 30));
        // and what is read
        assert_eq!(civil(at(2027, 1, 2, 23, 30) + zone(17).offset_at(at(2027, 1, 2, 23, 30))), ((0, 30), (2027, 1, 3, 0)));
        assert_eq!((zone(25).label(0), zone(3).label(0)), ("UTC+05:30".into(), "UTC-08:00".into()));
        assert_eq!(zone(999).name, "UTC");
        // (a number names one zone only)
        assert!(ZONES.iter().enumerate().all(|(i, z)| ZONES[i + 1..].iter().all(|o| o.id != z.id)));
    }

    #[test]
    fn figures_are_as_wide_as_their_height_says() {
        let w = figures_width("14:32", 200);
        assert!((figures_width("14:32", 400) - 2 * w).abs() <= 1);
        let mut l = CommandList::new();
        figures(&mut l, 10, 20, 200, "14:32", 0xFFFFFF);
        assert_eq!(l.len(), 5, "a polygon for each figure and the colon");
    }
}
