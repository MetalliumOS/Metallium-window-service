//! The time in large figures, and the date in words: what the home screen's clock tile and the lock screen's cover show.

use crate::clockfont::{CAP, GLYPHS};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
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

/// The time of day (hours, minutes) and the date (year, month 1-12, day, weekday 0 = Sunday) at `secs` seconds since 1970 (UTC).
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

/// A date in words: the weekday, the day and the month.
pub fn date_text(d: (i64, u32, u32, u32)) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    // (the day before the month, as Settings writes a date)
    format!("{}, {} {}", DAYS[d.3 as usize % 7], d.2, MONTHS[(d.1 as usize + 11) % 12])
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
    fn figures_are_as_wide_as_their_height_says() {
        let w = figures_width("14:32", 200);
        assert!((figures_width("14:32", 400) - 2 * w).abs() <= 1);
        let mut l = CommandList::new();
        figures(&mut l, 10, 20, 200, "14:32", 0xFFFFFF);
        assert_eq!(l.len(), 5, "a polygon for each figure and the colon");
    }
}
