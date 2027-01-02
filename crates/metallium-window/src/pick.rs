//! The pickers: a page the toolkit shows over an app's own for one choice (a date, a time, one of a list, a colour), and gives the app the answer
//! ([`crate::os::app::AppWindow::pick`], [`crate::os::app::View::picked`]). An app draws nothing and handles no touch for them.
//!
//! Magic shows what is chosen (the row in the middle of a date or time picker, the chosen item of a list, the headline saying what will be set); what
//! is pressed to act (Done, Cancel) is grey, as every button.
use crate::clock;
use crate::lang::tr;
use crate::scroll::{Scroll, Touch};
use crate::ui::{self, Frame, Ink, Tone};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{FaceId, Rect};
use metallium_window_proto::Phase;

/// What to pick, and where the picker starts.
#[derive(Clone, Debug)]
pub enum Pick {
    /// A date between the years `first` and `last`.
    Date { year: i32, month: u32, day: u32, first: i32, last: i32 },
    /// A time of day (24 hours).
    Time { hour: u32, minute: u32 },
    /// One of `items` (a dropdown's list), under `title`.
    List { title: String, items: Vec<String>, chosen: usize },
    /// A colour (`0xRRGGBB`), under `title`.
    Color { title: String, rgb: u32 },
}

/// What was picked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Picked {
    Date { year: i32, month: u32, day: u32 },
    Time { hour: u32, minute: u32 },
    Item(usize),
    Color(u32),
}

/// What a touch did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Nothing,
    Changed,
    Done(Picked),
    Cancelled,
}

/// The rows of a date or time column that show, the chosen one in the middle.
const ROWS: i32 = 5;

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// A column of a date or time picker: a list that comes to rest with one row in the middle.
#[derive(Default)]
struct Column {
    scroll: Scroll,
    /// Where it was drawn.
    r: Rect,
    count: usize,
    /// The row it is to be on before it was first drawn (rows have no height until then).
    start: Option<usize>,
    /// The row a tap sent it to.
    goal: Option<usize>,
}

impl Column {
    fn new(count: usize, at: usize) -> Column {
        Column { count, start: Some(at.min(count.saturating_sub(1))), ..Column::default() }
    }

    fn row(&self) -> i32 {
        (self.r.h / ROWS).max(1)
    }

    /// The row in the middle.
    fn at(&self) -> usize {
        if let Some(at) = self.start {
            return at;
        }
        let row = self.row();
        (((self.scroll.offset() + row / 2).max(0) / row) as usize).min(self.count.saturating_sub(1))
    }

    /// Place it at `r` with `count` rows, and move it on to `now`: a flick, then to rest on a row.
    fn settle(&mut self, r: Rect, count: usize, now: u64) {
        self.r = r;
        self.count = count;
        let row = self.row();
        self.scroll.set_bounds(r.h, (count as i32 - 1) * row + r.h);
        if let Some(at) = self.start.take() {
            self.scroll.set_offset(at.min(count - 1) as i32 * row);
            return;
        }
        self.scroll.update(now);
        if self.scroll.is_still() {
            let to = self.goal.unwrap_or_else(|| self.at()).min(count - 1) as i32 * row;
            let off = to - self.scroll.offset();
            let step = if off.abs() <= 3 { off } else { off / 3 };
            self.scroll.set_offset(self.scroll.offset() + step);
            if off == step {
                self.goal = None;
            }
        }
    }

    fn moving(&self, now: u64) -> bool {
        self.start.is_some() || self.goal.is_some() || self.scroll.moving(now) || self.scroll.offset() != self.at() as i32 * self.row()
    }

    /// A finger: true if the column has something to draw.
    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32, now: u64) -> bool {
        if phase == Phase::Down && self.r.contains(x, y) {
            self.goal = None;
        }
        match self.scroll.pointer(self.r, id, phase, x, y, now) {
            Touch::Tap(_, y) => {
                // (a tap on a row above or below the middle brings it there; the rows before the first are blank)
                let row = self.row();
                let i = y.div_euclid(row) - ROWS / 2;
                if i >= 0 && (i as usize) < self.count {
                    self.goal = Some(i as usize);
                }
                true
            }
            Touch::None => self.scroll.held(),
            _ => true,
        }
    }

    /// Its rows, as `label` names them: dim, and inside the band `band` white.
    fn draw(&self, f: &mut Frame, band: Rect, label: &dyn Fn(usize) -> String) {
        let (row, offset) = (self.row(), self.scroll.offset());
        let above = Rect::new(self.r.x, self.r.y, self.r.w, band.y - self.r.y);
        let below = Rect::new(self.r.x, band.y + band.h, self.r.w, self.r.y + self.r.h - band.y - band.h);
        let within = Rect::new(self.r.x, band.y, self.r.w, band.h);
        for (part, ink) in [(above, Ink::Dim), (within, Ink::Primary), (below, Ink::Dim)] {
            f.clipped(part, |f| {
                for i in 0..self.count {
                    let y = self.r.y + (i as i32 + ROWS / 2) * row - offset;
                    if y + row > part.y && y < part.y + part.h {
                        // (all on one line, whatever their letters: a month with a tail sits with the numbers)
                        let (text, (_, lh)) = (label(i), ui::measure(FaceId::Large, "Ag"));
                        f.text(self.r.x + (self.r.w - ui::measure(FaceId::Large, &text).0) / 2, y + (row - lh) / 2, FaceId::Large, ink, &text);
                    }
                }
            });
        }
    }
}

enum State {
    /// Day, month, year.
    Date { first: i32, columns: [Column; 3] },
    /// Hour, minute.
    Time { columns: [Column; 2] },
    List { title: String, items: Vec<String>, chosen: usize, scroll: Scroll, area: Rect, row: i32, revealed: bool },
    /// `hsv`: hue, saturation and brightness, each 0 to 100; `held`: the slider a finger is on.
    Color { title: String, rgb: u32, hsv: [u8; 3], sliders: [Rect; 3], held: Option<(u8, usize)> },
}

/// A picker on screen.
pub struct Picker {
    pub tag: u32,
    state: State,
    done: Rect,
    cancel: Rect,
    /// The button a finger is on: (finger, Done).
    pressed: Option<(u8, bool)>,
}

impl Picker {
    pub fn new(tag: u32, pick: Pick) -> Picker {
        let state = match pick {
            Pick::Date { year, month, day, first, last } => {
                let (first, last) = (first.min(last), last.max(first));
                let (year, month) = (year.clamp(first, last), month.clamp(1, 12));
                let days = clock::month_days(year as i64, month);
                let columns = [Column::new(days as usize, day.max(1) as usize - 1), Column::new(12, month as usize - 1), Column::new((last - first + 1) as usize, (year - first) as usize)];
                State::Date { first, columns }
            }
            Pick::Time { hour, minute } => State::Time { columns: [Column::new(24, hour as usize), Column::new(60, minute as usize)] },
            Pick::List { title, items, chosen } => State::List { title, items, chosen, scroll: Scroll::new(), area: Rect::default(), row: 1, revealed: false },
            Pick::Color { title, rgb } => State::Color { title, rgb: rgb & 0xFF_FFFF, hsv: to_hsv(rgb), sliders: [Rect::default(); 3], held: None },
        };
        Picker { tag, state, done: Rect::default(), cancel: Rect::default(), pressed: None }
    }

    /// What Done would give now.
    pub fn picked(&self) -> Picked {
        match &self.state {
            State::Date { first, columns } => {
                let (month, year) = (columns[1].at() as u32 + 1, *first + columns[2].at() as i32);
                Picked::Date { year, month, day: (columns[0].at() as u32 + 1).min(clock::month_days(year as i64, month)) }
            }
            State::Time { columns } => Picked::Time { hour: columns[0].at() as u32, minute: columns[1].at() as u32 },
            State::List { chosen, .. } => Picked::Item(*chosen),
            State::Color { rgb, .. } => Picked::Color(*rgb),
        }
    }

    /// Whether it moves by itself (draw again next tick).
    pub fn animating(&self, now: u64) -> bool {
        match &self.state {
            State::Date { columns, .. } => columns.iter().any(|c| c.moving(now)),
            State::Time { columns } => columns.iter().any(|c| c.moving(now)),
            State::List { scroll, .. } => scroll.moving(now),
            State::Color { .. } => false,
        }
    }

    pub fn draw(&mut self, f: &mut Frame) {
        let now = f.tick();
        let picked = self.picked();
        let title = match &self.state {
            State::Date { .. } => String::from(tr("Date")),
            State::Time { .. } => String::from(tr("Time")),
            State::List { title, .. } | State::Color { title, .. } => title.clone(),
        };
        let top = f.title(&title);
        let (c, safe, m) = (f.content(), f.safe(), f.margin());
        // (the buttons at the bottom: a list is chosen from by tapping it, so it has only Cancel)
        let bh = 140;
        let buttons = Rect::new(c.x, safe.y + safe.h - bh - m, c.w, bh);
        let half = (c.w - m / 2) / 2;
        if matches!(self.state, State::List { .. }) {
            self.done = Rect::default();
            self.cancel = buttons;
        } else {
            self.done = Rect::new(c.x, buttons.y, half, bh);
            self.cancel = Rect::new(c.x + c.w - half, buttons.y, half, bh);
            let lit = self.pressed.map(|p| p.1);
            f.button(self.done, Tone::Accent, tr("Done"), lit == Some(true));
        }
        f.button(self.cancel, Tone::Control, tr("Cancel"), self.pressed.map(|p| p.1) == Some(false));
        let body = Rect::new(c.x, top, c.w, (buttons.y - m - top).max(0));
        match &mut self.state {
            State::Date { first, columns } => {
                let Picked::Date { year, month, day } = picked else { return };
                let weekday = clock::civil(clock::local(clock::from_local(year as i64, month, day, 12, 0))).1;
                let name = clock::date_text(weekday);
                let area = columns_area(f, body, &format!("{name} {year}"));
                // (day, month and year: the month's names want the most room)
                let w = (area.w - m) / 10;
                let (a, b) = (Rect::new(area.x, area.y, w * 2, area.h), Rect::new(area.x + w * 2 + m / 2, area.y, w * 5, area.h));
                let last = Rect::new(b.x + b.w + m / 2, area.y, area.x + area.w - (b.x + b.w + m / 2), area.h);
                columns[2].settle(last, columns[2].count, now);
                columns[1].settle(b, 12, now);
                let year = *first + columns[2].at() as i32;
                columns[0].settle(a, clock::month_days(year as i64, columns[1].at() as u32 + 1) as usize, now);
                let band = band(area, columns[0].row());
                f.magic_tile(band);
                columns[0].draw(f, band, &|i| format!("{}", i + 1));
                columns[1].draw(f, band, &|i| String::from(tr(MONTHS[i % 12])));
                let first = *first;
                columns[2].draw(f, band, &|i| format!("{}", first + i as i32));
            }
            State::Time { columns } => {
                let Picked::Time { hour, minute } = picked else { return };
                let area = columns_area(f, body, &format!("{hour:02}:{minute:02}"));
                let half = (area.w - m) / 2;
                columns[0].settle(Rect::new(area.x, area.y, half, area.h), 24, now);
                columns[1].settle(Rect::new(area.x + area.w - half, area.y, half, area.h), 60, now);
                let band = band(area, columns[0].row());
                f.magic_tile(band);
                columns[0].draw(f, band, &|i| format!("{i:02}"));
                columns[1].draw(f, band, &|i| format!("{i:02}"));
            }
            State::List { items, chosen, scroll, area, row, revealed, .. } => {
                *area = body;
                *row = f.row_height();
                scroll.set_bounds(body.h, items.len() as i32 * *row);
                if !*revealed {
                    *revealed = true;
                    scroll.reveal(*chosen as i32 * *row, *row);
                }
                scroll.update(now);
                let (off, row) = (scroll.offset(), *row);
                f.clipped(body, |f| {
                    for (i, item) in items.iter().enumerate() {
                        let r = Rect::new(body.x, body.y + i as i32 * row - off, body.w, row);
                        if r.y + r.h > body.y && r.y < body.y + body.h {
                            f.radio(r, item, i == *chosen, true, false);
                        }
                    }
                });
            }
            State::Color { rgb, hsv, sliders, .. } => {
                let preview = Rect::new(body.x, body.y + m, body.w, (body.h / 4).max(80));
                let _ = f.list().fill(preview, *rgb);
                let mut y = preview.y + preview.h + 12;
                f.text(body.x, y, FaceId::Caption, Ink::Dim, &format!("#{rgb:06X}"));
                y += ui::measure(FaceId::Caption, "#").1 + m;
                let sh = f.slider_height();
                let [h, s, v] = *hsv;
                for (i, name) in ["Hue", "Saturation", "Brightness"].into_iter().map(tr).enumerate() {
                    f.text(body.x, y, FaceId::Body, Ink::Secondary, name);
                    y += ui::measure(FaceId::Body, name).1 + 8;
                    sliders[i] = Rect::new(body.x, y, body.w, sh);
                    f.gradient_slider(sliders[i], hsv[i], |t| {
                        let mut c = [h, s.max(if i == 0 { 60 } else { 0 }), v.max(if i == 2 { 0 } else { 60 })];
                        c[i] = t as u8;
                        from_hsv(c)
                    });
                    y += sh + m;
                }
            }
        }
    }

    pub fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32, now: u64) -> Outcome {
        // the buttons
        let on = if self.done.contains(x, y) { Some(true) } else { self.cancel.contains(x, y).then_some(false) };
        match (phase, self.pressed) {
            (Phase::Down, None) if on.is_some() => {
                self.pressed = on.map(|b| (id, b));
                return Outcome::Changed;
            }
            (_, Some((i, done))) if i == id => {
                if phase == Phase::Move && on == Some(done) {
                    return Outcome::Nothing;
                }
                self.pressed = None;
                return match (phase, on == Some(done)) {
                    (Phase::Up, true) if done => Outcome::Done(self.picked()),
                    (Phase::Up, true) => Outcome::Cancelled,
                    _ => Outcome::Changed,
                };
            }
            _ => {}
        }
        let changed = |b: bool| if b { Outcome::Changed } else { Outcome::Nothing };
        match &mut self.state {
            State::Date { columns, .. } => changed(columns.iter_mut().fold(false, |any, c| c.pointer(id, phase, x, y, now) | any)),
            State::Time { columns } => changed(columns.iter_mut().fold(false, |any, c| c.pointer(id, phase, x, y, now) | any)),
            State::List { items, chosen, scroll, area, row, .. } => match scroll.pointer(*area, id, phase, x, y, now) {
                Touch::Tap(_, y) => match usize::try_from(y.div_euclid(*row)).ok().filter(|&i| i < items.len()) {
                    Some(i) => {
                        *chosen = i;
                        Outcome::Done(Picked::Item(i))
                    }
                    None => Outcome::Nothing,
                },
                Touch::None => changed(scroll.held()),
                _ => Outcome::Changed,
            },
            State::Color { rgb, hsv, sliders, held, .. } => {
                match phase {
                    Phase::Down if held.is_none() => *held = sliders.iter().position(|r| r.contains(x, y)).map(|i| (id, i)),
                    _ => {}
                }
                let Some((_, i)) = held.filter(|h| h.0 == id) else { return Outcome::Nothing };
                if matches!(phase, Phase::Up | Phase::Cancel) {
                    *held = None;
                }
                if phase == Phase::Cancel {
                    return Outcome::Nothing;
                }
                let v = ui::slider_value(sliders[i], x);
                if v == hsv[i] {
                    return Outcome::Nothing;
                }
                hsv[i] = v;
                *rgb = from_hsv(*hsv);
                Outcome::Changed
            }
        }
    }
}

/// The headline saying what will be set (Magic), and under it where the columns go.
fn columns_area(f: &mut Frame, body: Rect, headline: &str) -> Rect {
    let m = f.margin();
    let lh = ui::measure(FaceId::Large, "Ag").1;
    let ink = f.magic_ink();
    let _ = f.list().label(body.x, body.y + m / 2, FaceId::Large, ink, 255, headline);
    let y = body.y + m / 2 + lh + m;
    let h = (body.y + body.h - y).max(ROWS);
    // (rows as high as a row of a list and a half, less when there is no room)
    let row = (f.row_height() * 5 / 4).min(h / ROWS);
    Rect::new(body.x, y + (h - row * ROWS) / 2, body.w, row * ROWS)
}

/// The row in the middle of the columns' area: what is chosen.
fn band(area: Rect, row: i32) -> Rect {
    Rect::new(area.x, area.y + (ROWS / 2) * row, area.w, row)
}

/// `0xRRGGBB` of hue, saturation and brightness, each 0 to 100.
fn from_hsv([h, s, v]: [u8; 3]) -> u32 {
    let (h, s, v) = (h.min(100) as u32 * 359 / 100, s.min(100) as u32, v.min(100) as u32);
    let top = (v * 255 + 50) / 100;
    let c = top * s / 100;
    let x = c * (60 - (h % 120).abs_diff(60)) / 60;
    let (r, g, b) = match h / 60 {
        0 => (c, x, 0),
        1 => (x, c, 0),
        2 => (0, c, x),
        3 => (0, x, c),
        4 => (x, 0, c),
        _ => (c, 0, x),
    };
    let m = top - c;
    (r + m) << 16 | (g + m) << 8 | (b + m)
}

/// Hue, saturation and brightness (0 to 100) of `0xRRGGBB`.
fn to_hsv(rgb: u32) -> [u8; 3] {
    let (r, g, b) = ((rgb >> 16 & 255) as i32, (rgb >> 8 & 255) as i32, (rgb & 255) as i32);
    let (top, low) = (r.max(g).max(b), r.min(g).min(b));
    let c = top - low;
    let h = if c == 0 {
        0
    } else if top == r {
        (60 * (g - b) / c).rem_euclid(360)
    } else if top == g {
        60 * (b - r) / c + 120
    } else {
        60 * (r - g) / c + 240
    };
    let s = if top == 0 { 0 } else { (c * 100 + top / 2) / top };
    [((h * 100 + 179) / 359).min(100) as u8, s as u8, ((top * 100 + 127) / 255) as u8]
}

#[cfg(test)]
mod tests {
    use super::*;
    use metallium_window_proto::Theme;

    /// A picker drawn on a phone's screen at tick `now`.
    fn draw(p: &mut Picker, now: u64) {
        let mut f = Frame::new((1080, 2340), (80, 120), Theme::default()).at(now).over_wallpaper();
        p.draw(&mut f);
    }

    /// Draw until it rests.
    fn rest(p: &mut Picker, mut now: u64) -> u64 {
        draw(p, now);
        for _ in 0..600 {
            if !p.animating(now) {
                return now;
            }
            now += 1;
            draw(p, now);
        }
        panic!("the picker never rests");
    }

    fn tap(p: &mut Picker, x: i32, y: i32, now: u64) -> Outcome {
        p.pointer(0, Phase::Down, x, y, now);
        p.pointer(0, Phase::Up, x, y, now + 2)
    }

    fn middle(r: Rect) -> (i32, i32) {
        (r.x + r.w / 2, r.y + r.h / 2)
    }

    fn columns(p: &Picker) -> &[Column] {
        match &p.state {
            State::Date { columns, .. } => columns,
            State::Time { columns } => columns,
            _ => &[],
        }
    }

    #[test]
    fn a_date_picker_starts_on_its_date_and_done_gives_it() {
        let mut p = Picker::new(1, Pick::Date { year: 2027, month: 1, day: 2, first: 2026, last: 2036 });
        let now = rest(&mut p, 10);
        assert_eq!(p.picked(), Picked::Date { year: 2027, month: 1, day: 2 });
        let (x, y) = middle(p.done);
        assert_eq!(tap(&mut p, x, y, now), Outcome::Done(Picked::Date { year: 2027, month: 1, day: 2 }));
    }

    #[test]
    fn a_tap_on_a_row_brings_it_to_the_middle_and_a_short_month_keeps_the_day_in_it() {
        let mut p = Picker::new(1, Pick::Date { year: 2027, month: 1, day: 31, first: 2026, last: 2036 });
        let mut now = rest(&mut p, 10);
        // (the row under the middle of the month's column: February)
        let r = columns(&p)[1].r;
        let row = columns(&p)[1].row();
        tap(&mut p, r.x + r.w / 2, r.y + 3 * row + row / 2, now);
        now = rest(&mut p, now + 3);
        assert_eq!(p.picked(), Picked::Date { year: 2027, month: 2, day: 28 });
        assert_eq!(columns(&p)[0].scroll.offset(), 27 * columns(&p)[0].row());
        let _ = now;
    }

    #[test]
    fn a_dragged_column_comes_to_rest_on_a_row() {
        let mut p = Picker::new(1, Pick::Time { hour: 10, minute: 30 });
        let now = rest(&mut p, 10);
        let (r, row) = (columns(&p)[1].r, columns(&p)[1].row());
        let (x, y) = middle(r);
        p.pointer(0, Phase::Down, x, y, now);
        for i in 1..=30 {
            p.pointer(0, Phase::Move, x, y - i * row / 12, now + i as u64 * 3);
            draw(&mut p, now + i as u64 * 3);
        }
        p.pointer(0, Phase::Up, x, y - 30 * row / 12, now + 93);
        rest(&mut p, now + 94);
        let c = &columns(&p)[1];
        assert_eq!(c.scroll.offset() % row, 0);
        let Picked::Time { hour, minute } = p.picked() else { panic!() };
        assert_eq!(hour, 10);
        assert!(minute > 30, "{minute}");
    }

    #[test]
    fn cancel_and_a_list_item() {
        let items = (0..40).map(|i| format!("Item {i}")).collect();
        let mut p = Picker::new(2, Pick::List { title: String::from("Zone"), items, chosen: 30 });
        draw(&mut p, 10);
        let State::List { area, row, ref scroll, .. } = p.state else { panic!() };
        // (the chosen one is shown)
        let y = area.y + 30 * row - scroll.offset();
        assert!(y >= area.y && y + row <= area.y + area.h);
        assert_eq!(tap(&mut p, area.x + 20, y - row / 2, 20), Outcome::Done(Picked::Item(29)));
        let (x, y) = middle(p.cancel);
        assert_eq!(tap(&mut p, x, y, 30), Outcome::Cancelled);
    }

    #[test]
    fn a_colour_keeps_its_value_until_a_slider_moves() {
        let mut p = Picker::new(3, Pick::Color { title: String::from("Colour"), rgb: 0x3366CC });
        draw(&mut p, 10);
        assert_eq!(p.picked(), Picked::Color(0x3366CC));
        let State::Color { sliders, .. } = p.state else { panic!() };
        // (brightness to nothing: black)
        p.pointer(0, Phase::Down, sliders[2].x, sliders[2].y + 4, 20);
        p.pointer(0, Phase::Up, sliders[2].x, sliders[2].y + 4, 22);
        assert_eq!(p.picked(), Picked::Color(0));
        for rgb in [0xFF0000, 0x00FF00, 0x0000FF, 0xFFFFFF, 0x808080] {
            // (the sliders have 101 places: a hue is kept to 3.6 degrees)
            let back = from_hsv(to_hsv(rgb));
            assert!([16, 8, 0].iter().all(|s| (back >> s & 255).abs_diff(rgb >> s & 255) <= 12), "{rgb:06X} {back:06X}");
        }
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    use crate::ui::Frame;
    use metallium_window_proto::Theme;
    extern crate std;

    /// `more`'s fills and words after `list`'s (the dialog's own window over the page).
    fn metallium_draw_soft_append(list: &mut metallium_draw::CommandList, more: &metallium_draw::CommandList) {
        use metallium_draw::Cmd;
        for &c in more.commands() {
            let _ = match c {
                Cmd::PushClip(r) => list.push_clip(r),
                Cmd::PopClip => list.pop_clip(),
                Cmd::Fill { r, color } => list.fill(r, color),
                Cmd::FillRound { r, radius, color, alpha } => list.fill_round(r, radius, color, alpha),
                Cmd::Label { x, y, face, color, alpha, text } => list.label(x, y, face, color, alpha, more.text_of(text)),
                _ => Ok(()),
            };
        }
    }

    /// Pictures of the pickers and the new controls over a red wallpaper: `PREVIEW=/some/dir cargo test -p metallium-window pick_preview -- --ignored`.
    #[test]
    #[ignore]
    fn pick_preview() {
        let Ok(dir) = std::env::var("PREVIEW") else { return };
        let (w, h) = (1080u32, 2340u32);
        let save = |name: &str, draw: &mut dyn FnMut(&mut Frame)| {
            let mut holes = Vec::new();
            let mut buf = std::vec![0u32; (w * h) as usize];
            // (twice, as the app window does: the page is cut where the first drawing left holes)
            for _ in 0..2 {
                let mut f = Frame::new((w, h), (80, 120), Theme::default()).at(100).over_wallpaper();
                ui::fill_page(f.list(), Rect::new(0, 0, w as i32, h as i32), &holes);
                draw(&mut f);
                holes = f.holes().to_vec();
                let l = f.into_list();
                buf.fill(0x8A1C3C);
                let mut c = metallium_gfx::Canvas::new(&mut buf, w as _, h as _, w as _);
                metallium_draw_soft::render(&l, &metallium_draw::NoImages, &mut c);
            }
            let mut out = std::format!("P6 {w} {h} 255\n").into_bytes();
            for p in &buf {
                out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
            }
            std::fs::write(std::format!("{dir}/{name}.ppm"), out).unwrap();
        };
        let mut date = Picker::new(1, Pick::Date { year: 2027, month: 1, day: 2, first: 2024, last: 2099 });
        save("date", &mut |f| date.draw(f));
        let mut colour = Picker::new(1, Pick::Color { title: String::from("Colour"), rgb: 0x3366CC });
        save("colour", &mut |f| colour.draw(f));
        save("controls", &mut |f| {
            let c = f.content();
            let mut y = f.title("Controls");
            for (i, n) in ["Small", "Medium", "Large"].iter().enumerate() {
                f.radio(Rect::new(c.x, y, c.w, 110), n, i == 1, true, false);
                y += 110;
            }
            let rh = f.row_height();
            f.dropdown(Rect::new(c.x, y, c.w, rh), "Fruit", "Apple", true, false);
            f.stepper(Rect::new(c.x, y + rh, c.w, rh), "Number", "3", 0);
            y += 2 * rh + 20;
            let mut note = ui::TextField::multiline(0);
            note.tap(Rect::new(c.x, y, c.w, 320), c.x + 30, y + 30);
            note.insert_str("A note of several lines, long enough that it has to wrap onto the next one.\nAnd a second paragraph.");
            f.text_field(Rect::new(c.x, y, c.w, 320), &note, "Note");
            y += 340;
            use crate::ui::Icon;
            let iw = (c.w - 60) / 7;
            for (i, icon) in [Icon::Add, Icon::Delete, Icon::Search, Icon::Share, Icon::Edit, Icon::Close, Icon::Play].iter().enumerate() {
                f.icon_button(Rect::new(c.x + i as i32 * (iw + 10), y, iw, iw), *icon, false);
            }
        });
        let dialog = crate::dialog::Dialog::new("Delete the note?", "What is written in the field is removed. It cannot be brought back.").ok("Delete").cancel("Keep");
        save("dialog", &mut |f| {
            f.title("Notes");
            let c = f.content();
            f.button(Rect::new(c.x, 900, c.w, 140), Tone::Control, "A button on the page", false);
            let l = dialog.list(&Theme::default(), (1080, 2340), (80, 120), None, 1000);
            metallium_draw_soft_append(f.list(), &l);
        });
    }
}
