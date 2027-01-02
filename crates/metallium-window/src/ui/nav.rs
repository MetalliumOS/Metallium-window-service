//! Getting around a page: tabs, a search box, and the spinner for work of unknown length.
//!
//! Tabs are as Windows Phone 8.1's pivot: the title stays, the tabs' names stand over the pages with the chosen one first, and only the pages move. The page
//! follows the finger with the next one beside it, and they go round (after the last comes the first). Nothing here is a page transition: that is for opening
//! another page, not for the next tab of this one.
use super::*;
use metallium_window_proto::Phase;

/// How long a page takes to settle (ticks of 10 ms), how far a finger goes before its drag is a page's, and how quick a flick is.
const SETTLE_TICKS: u64 = 25;
const SLOP: i32 = 24;
const FLICK_TICKS: u64 = 30;

/// Which of the tabs shows, and where its page is while it moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Tabs {
    pub index: usize,
    count: usize,
    /// How far the page is from its place while a finger has it (right is more).
    off: i32,
    /// The page beside it while it is not in its place, and on which side (1: to its right, -1: to its left).
    beside: Option<(usize, i32)>,
    /// The finger: which, where it went down, when, and whether it drags the page.
    finger: Option<(u8, i32, i32, u64, bool)>,
    /// Let go of: how far from its place the page was, and when.
    slide: Option<(i32, u64)>,
    /// How far apart the pages are (the window's width).
    width: i32,
}

/// What a finger did to the tabs ([`Tabs::pointer`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabTouch {
    /// Nothing of the tabs': the finger is for what is on the page.
    None,
    /// The finger drags the page: whatever else followed it is to let go (send your scroller a `Phase::Cancel`). Draw again.
    Drag,
    /// It was let go far enough: [`Tabs::index`] is another. Draw again.
    Changed,
}

impl Tabs {
    pub fn new(count: usize) -> Tabs {
        Tabs { count, ..Tabs::default() }
    }

    /// How far the page is from its place at tick `now`.
    pub fn offset(&self, now: u64) -> i32 {
        match self.slide {
            Some((from, t0)) => from - (from as i64 * ease_out((now.saturating_sub(t0) * 1000 / SETTLE_TICKS).min(1000) as i32) as i64 / 1000) as i32,
            None => self.off,
        }
    }

    /// Whether a page is on its way to its place (`View::animating`).
    pub fn animating(&self, now: u64) -> bool {
        // (a few ticks more than it takes, so that it is drawn in its place)
        self.slide.is_some_and(|(_, t0)| now <= t0 + SETTLE_TICKS + 4)
    }

    /// The pages that show at tick `now`: which, and how far from the place each is.
    pub fn showing(&self, now: u64) -> impl Iterator<Item = (usize, i32)> {
        let off = self.offset(now);
        let beside = self.beside.filter(|_| off != 0).map(|(i, side)| (i, off + side * self.width));
        core::iter::once((self.index, off)).chain(beside)
    }

    /// Show tab `to`, its page coming in from the side it lies on. False: it shows already.
    pub fn show(&mut self, to: usize, now: u64) -> bool {
        if to == self.index || to >= self.count {
            return false;
        }
        let side = if to > self.index { 1 } else { -1 };
        self.beside = Some((self.index, -side));
        self.index = to;
        self.finger = None;
        self.off = 0;
        self.slide = (self.width > 0).then_some((side * self.width, now));
        true
    }

    /// A finger over the pages, which take `area`. Give it the fingers that go down where nothing else moves sideways.
    pub fn pointer(&mut self, area: Rect, id: u8, phase: Phase, x: i32, y: i32, now: u64) -> TabTouch {
        self.width = area.w;
        if self.count < 2 {
            return TabTouch::None;
        }
        if phase == Phase::Down {
            if self.finger.is_none() && area.contains(x, y) {
                // (a page still on its way is there at once)
                (self.slide, self.off) = (None, 0);
                self.finger = Some((id, x, y, now, false));
            }
            return TabTouch::None;
        }
        let Some((finger, x0, y0, t0, dragging)) = self.finger.filter(|f| f.0 == id) else { return TabTouch::None };
        let (dx, dy) = (x - x0, y - y0);
        match phase {
            Phase::Move => {
                if !dragging {
                    if dx.abs() > SLOP && 2 * dx.abs() > 3 * dy.abs() {
                        self.finger = Some((finger, x0, y0, t0, true));
                    } else {
                        if dy.abs() > SLOP {
                            // (it scrolls the page)
                            self.finger = None;
                        }
                        return TabTouch::None;
                    }
                }
                self.off = dx.clamp(-self.width, self.width);
                let side = if self.off < 0 { 1 } else { -1 };
                self.beside = Some(((self.index as i32 + side).rem_euclid(self.count as i32) as usize, side));
                TabTouch::Drag
            }
            Phase::Up | Phase::Cancel => {
                self.finger = None;
                if !dragging {
                    return TabTouch::None;
                }
                let flick = now.saturating_sub(t0) < FLICK_TICKS && self.off.abs() > SLOP;
                let mut left = core::mem::take(&mut self.off);
                let mut turned = false;
                if let Some((to, side)) = self.beside.filter(|_| phase == Phase::Up && (left.abs() > self.width / 4 || flick)) {
                    // (the two change places, each staying where it is)
                    self.beside = Some((self.index, -side));
                    self.index = to;
                    left += side * self.width;
                    turned = true;
                }
                self.slide = Some((left, now));
                if turned { TabTouch::Changed } else { TabTouch::Drag }
            }
            _ => TabTouch::None,
        }
    }

    /// A tap on a tab's name, the names drawn at `r` ([`Frame::tabs`]). True: another tab shows.
    pub fn tap(&mut self, r: Rect, labels: &[&str], x: i32, y: i32, now: u64) -> bool {
        self.width = self.width.max(2 * r.x + r.w);
        let gap = header_gap(r);
        let mut at = r.x;
        for k in 0..labels.len() {
            let i = (self.index + k) % labels.len();
            let w = header_width(labels[i], gap);
            if Rect::new(at - gap / 2, r.y, w, r.h).contains(x, y) {
                return self.show(i, now);
            }
            at += w;
        }
        false
    }

    /// How far the row of names is moved at tick `now` from where the chosen one is first: with the page, by the widths of the names between.
    fn header_shift(&self, labels: &[&str], gap: i32, now: u64) -> i32 {
        let (off, n) = (self.offset(now), labels.len());
        let Some((other, side)) = self.beside.filter(|_| off != 0 && self.width > 0 && n > 1) else { return 0 };
        // (from the first of the two, as the names go round, to the second)
        let (a, b) = if side > 0 { (self.index, other) } else { (other, self.index) };
        let between: i32 = (0..(b + n - a) % n).map(|k| header_width(labels[(a + k) % n], gap)).sum();
        (off as i64 * between as i64 / self.width as i64) as i32
    }
}

/// The space between two names.
fn header_gap(r: Rect) -> i32 {
    r.h * 2 / 5
}

/// How much room a name takes, with the space after it.
fn header_width(label: &str, gap: i32) -> i32 {
    measure(FaceId::Large, label).0 + gap
}

/// A search box's parts in `r`: the symbol, the field typed in, and the cross that empties it.
pub fn search_parts(r: Rect) -> (Rect, Rect, Rect) {
    let icon = Rect::new(r.x, r.y, r.h, r.h);
    let clear = Rect::new(r.x + r.w - r.h, r.y, r.h, r.h);
    (icon, Rect::new(r.x + r.h, r.y, (r.w - 2 * r.h).max(0), r.h), clear)
}

/// Whether `text` is what `query` searches for: every word of the query is somewhere in it, whatever the capitals.
pub fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    query.split_whitespace().all(|w| text.contains(&w.to_lowercase()))
}

impl Frame {
    /// The tabs' names in `r`: the chosen one first and bright, those after it dimmed, going round; they move with the pages. Tell taps to [`Tabs::tap`].
    pub fn tabs(&mut self, r: Rect, labels: &[&str], tabs: &Tabs) {
        let n = labels.len();
        if n == 0 {
            return;
        }
        let (gap, now) = (header_gap(r), self.now);
        let mut x = r.x + tabs.header_shift(labels, gap, now);
        // (the one before the chosen comes in from the left as the names move right)
        let mut k = n - 1;
        x -= header_width(labels[(tabs.index + k) % n], gap);
        for _ in 0..2 * n {
            let i = (tabs.index + k) % n;
            let w = header_width(labels[i], gap);
            if x + w > 0 {
                let t = Rect::new(x, r.y, w, r.h);
                self.paint(|p, h, s| (p.tab)(h, s, area(t), paint::Str::new(labels[i]), (i == tabs.index) as u32));
            }
            x += w;
            k = (k + 1) % n;
            if x >= self.size.0 {
                break;
            }
        }
    }

    /// The pages of the tabs, over `area` (the window's whole width, under the names): `draw` is called for the chosen tab and, while the pages move, for the
    /// one beside it. It draws that tab with [`scrolled`](Self::scrolled), at the same place for each: the toolkit puts the pieces where the page is.
    pub fn pivot(&mut self, area: Rect, tabs: &Tabs, mut draw: impl FnMut(&mut Frame, usize)) {
        let (base, now) = (self.parts_seen, self.now);
        let mut used = 0;
        for (tab, left) in tabs.showing(now) {
            // (each tab's pieces are known by its number, not by the order they are drawn in: a page that changes places keeps them)
            let part = base + tab as u32;
            self.parts_seen = part;
            self.slide = Some((area, left));
            draw(self, tab);
            used = used.max(self.parts_seen.max(part + 1));
        }
        self.slide = None;
        self.parts_seen = used.max(base + tabs.count as u32);
    }

    /// A search box in `r` ([`search_parts`]): a magnifier, the field (`hint` while it is empty) and, once something is typed, a cross.
    /// Give its taps to `field` with the middle part's rectangle, and clear it for a tap on the third.
    pub fn search_box(&mut self, r: Rect, field: &TextField, hint: &str) {
        let (icon, middle, clear) = search_parts(r);
        let side = r.h / 2;
        self.icon(Rect::new(icon.x + (icon.w - side) / 2, icon.y + (icon.h - side) / 2, side, side), Icon::Search, Ink::Dim);
        self.text_field(middle, field, hint);
        if !field.text().is_empty() {
            self.icon(Rect::new(clear.x + (clear.w - side) / 2, clear.y + (clear.h - side) / 2, side, side), Icon::Close, Ink::Secondary);
        }
    }

    /// Work of unknown length going on: dots going round in `r`. It moves by the frame's tick: say so in `View::animating` while it shows.
    pub fn spinner(&mut self, r: Rect) {
        let phase = (self.now / 8) as u32;
        self.paint(|p, h, s| (p.spinner)(h, s, area(r), phase));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_follows_the_finger_and_goes_round() {
        let area = Rect::new(0, 300, 1000, 1500);
        let mut t = Tabs::new(3);
        // a sideways drag takes the page with it, the one before (the last) beside it
        assert_eq!(t.pointer(area, 1, Phase::Down, 100, 900, 0), TabTouch::None);
        assert_eq!(t.pointer(area, 1, Phase::Move, 400, 920, 50), TabTouch::Drag);
        assert_eq!(t.showing(50).collect::<Vec<_>>(), [(0, 300), (2, -700)]);
        assert_eq!(t.pointer(area, 1, Phase::Up, 400, 920, 60), TabTouch::Changed, "past a quarter");
        assert_eq!(t.index, 2);
        assert_eq!(t.showing(60).collect::<Vec<_>>(), [(2, -700), (0, 300)], "each stays where it was");
        assert!(t.animating(70));
        assert_eq!(t.showing(60 + SETTLE_TICKS).collect::<Vec<_>>(), [(2, 0)]);
        // not far enough and slowly: back it goes
        t.pointer(area, 1, Phase::Down, 500, 900, 200);
        t.pointer(area, 1, Phase::Move, 400, 900, 250);
        assert_eq!(t.pointer(area, 1, Phase::Up, 400, 900, 300), TabTouch::Drag);
        assert_eq!((t.index, t.offset(300), t.offset(300 + SETTLE_TICKS)), (2, -100, 0));
        // quick, a short way is enough
        t.pointer(area, 1, Phase::Down, 500, 900, 400);
        t.pointer(area, 1, Phase::Move, 420, 900, 402);
        assert_eq!(t.pointer(area, 1, Phase::Up, 420, 900, 405), TabTouch::Changed);
        assert_eq!(t.index, 0);
        // downwards it is the page's own scroll
        t.pointer(area, 1, Phase::Down, 500, 900, 500);
        assert_eq!(t.pointer(area, 1, Phase::Move, 510, 1100, 510), TabTouch::None);
        assert_eq!(t.pointer(area, 1, Phase::Move, 900, 1100, 520), TabTouch::None);
    }

    #[test]
    fn a_tab_is_chosen_by_its_name_and_the_chosen_one_stands_first() {
        let r = Rect::new(40, 100, 920, 100);
        let labels = ["One", "Two", "Three"];
        let gap = header_gap(r);
        let mut t = Tabs::new(3);
        assert!(!t.tap(r, &labels, r.x + 5, 150, 0), "it shows already");
        assert!(t.tap(r, &labels, r.x + header_width("One", gap) + 5, 150, 0));
        assert_eq!(t.index, 1);
        // the names start where they stood and end with the new one first
        assert_eq!(t.header_shift(&labels, gap, 0), header_width("One", gap));
        assert_eq!(t.header_shift(&labels, gap, SETTLE_TICKS), 0);
        assert!(!t.tap(r, &labels, r.x + 5, 500, 0));
    }

    #[test]
    fn a_search_finds_every_word_whatever_the_capitals() {
        assert!(matches("", "anything"));
        assert!(matches("WIFI net", "Network and Wifi"));
        assert!(!matches("wifi blue", "Network and Wifi"));
    }
}
