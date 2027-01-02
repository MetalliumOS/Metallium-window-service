//! Getting around a page: tabs, a search box, and the spinner for work of unknown length.
//!
//! Tabs are as Windows Phone 8.1's pivot: the title stays, the tabs' names stand over the pages with the chosen one first, and only the pages move. The page
//! follows the finger with the next one beside it, and they go round (after the last comes the first). Nothing here is a page transition: that is for opening
//! another page, not for the next tab of this one.
//!
//! What moves sideways on a page (a slider, a strip, a swipe row, a zoomed picture, selected text) keeps the finger that lands on it: the drawing tells the
//! tabs where those are. Anywhere else on the page, and on the names, a sideways drag turns the page.
use super::*;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell};
use metallium_window_proto::Phase;

/// How long a page takes to settle (ticks of 10 ms), how far a finger goes before its drag is a page's, and how quick a flick is.
const SETTLE_TICKS: u64 = 25;
const SLOP: i32 = 24;
const FLICK_TICKS: u64 = 30;

/// What the last drawing says of the tabs' page: shared by clones, so a view that draws from a copy keeps it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Drawn {
    /// Where the showing page's sideways controls are.
    held: RefCell<Vec<Rect>>,
    /// The row of names, and each name's place with its tab's number.
    names: RefCell<(Rect, Vec<(Rect, usize)>)>,
    /// The tabs whose pages the last drawing had (a bit each): shown or drawn ahead.
    there: Cell<u32>,
}

/// The most pieces a frame may have with the pages beside drawn ahead (an app has [`metallium_window_proto::MAX_WINDOWS`] windows, menus and dialogs among them).
const AHEAD_PARTS: usize = 18;

/// Which of the tabs shows, and where its page is while it moves.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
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
    drawn: Rc<Drawn>,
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
            Some((from, t0)) => from - (from as i64 * ease_out(crate::anim::progress(now, t0, SETTLE_TICKS)) as i64 / 1000) as i32,
            None => self.off,
        }
    }

    /// Send the page that is `from` away to its place, from tick `now` on.
    fn set_off(&mut self, from: i32, now: u64) {
        self.slide = (from != 0).then_some((from, now));
    }

    /// Whether something of the tabs moves at tick `now`: a finger drags a page, or one is on its way.
    fn moving(&self, now: u64) -> bool {
        self.finger.is_some_and(|f| f.4) || self.slide.is_some_and(|(_, t0)| now < t0 + SETTLE_TICKS)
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
        self.set_off(if self.width > 0 { side * self.width } else { 0 }, now);
        true
    }

    /// A finger on the tabs: on their names, or on the pages, which take `area`. Give it every finger: one that lands on something that moves sideways is
    /// that thing's, and this answers [`TabTouch::None`] to it. A tap on a name shows that tab.
    pub fn pointer(&mut self, area: Rect, id: u8, phase: Phase, x: i32, y: i32, now: u64) -> TabTouch {
        self.width = area.w;
        if self.count < 2 {
            return TabTouch::None;
        }
        if phase == Phase::Down {
            if self.finger.is_some_and(|f| f.0 != id) {
                // (two fingers turn no page)
                if !self.finger.is_some_and(|f| f.4) {
                    self.finger = None;
                }
                return TabTouch::None;
            }
            let on_names = self.drawn.names.borrow().0.contains(x, y);
            let taken = self.drawn.held.borrow().iter().any(|r| r.contains(x, y));
            if on_names || (area.contains(x, y) && !taken) {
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
                    // (a tap on a name)
                    if phase == Phase::Up && dx.abs() <= SLOP && dy.abs() <= SLOP && self.drawn.names.borrow().0.contains(x0, y0) {
                        let named = self.drawn.names.borrow().1.iter().find(|n| n.0.contains(x, y)).map(|n| n.1);
                        if named.is_some_and(|to| self.show(to, now)) {
                            return TabTouch::Changed;
                        }
                    }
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
                self.set_off(left, now);
                if turned { TabTouch::Changed } else { TabTouch::Drag }
            }
            _ => TabTouch::None,
        }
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

/// The keys of the two pieces that hold the names (a page's own pieces are counted from 0).
const NAMES_KEY: u32 = 0xFFFF_0000;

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
    /// The tabs' names in `r`: the chosen one first and bright, those after it dimmed, going round; they move with the pages. [`Tabs::pointer`] takes their taps and drags.
    pub fn tabs(&mut self, r: Rect, labels: &[&str], tabs: &Tabs) {
        let n = labels.len();
        if n == 0 {
            return;
        }
        let (gap, now) = (header_gap(r), self.now);
        if self.layered && r.h <= PIECE && self.tabs_moved(r, labels, tabs) {
            return;
        }
        let mut names = Vec::new();
        let mut x = r.x + tabs.header_shift(labels, gap, now);
        // (the one before the chosen comes in from the left as the names move right)
        let mut k = n - 1;
        x -= header_width(labels[(tabs.index + k) % n], gap);
        for _ in 0..2 * n {
            let i = (tabs.index + k) % n;
            let w = header_width(labels[i], gap);
            if x + w > 0 {
                let t = Rect::new(x, r.y, w, r.h);
                names.push((Rect::new(x - gap / 2, r.y, w, r.h), i));
                self.paint(|p, h, s| (p.tab)(h, s, area(t), paint::Str::new(labels[i]), (i == tabs.index) as u32));
            }
            x += w;
            k = (k + 1) % n;
            if x >= self.size.0 {
                break;
            }
        }
        *tabs.drawn.names.borrow_mut() = (Rect::new(0, r.y, self.size.0, r.h), names);
    }

    /// The names of [`tabs`](Self::tabs) in pieces of their own, which only move: drawn into the page, the row was drawn again at every step of a slide, and on
    /// the phone that alone took the screen past its 16.7 ms. Two pieces side by side hold them, one after the other and round again; together they cover the
    /// screen wherever the names have got to. (False: names longer in all than the screen is wide, which two pieces cannot hold round.)
    fn tabs_moved(&mut self, r: Rect, labels: &[&str], tabs: &Tabs) -> bool {
        let (gap, now, sw, n) = (header_gap(r), self.now, self.size.0, labels.len());
        let widths: Vec<i32> = labels.iter().map(|l| header_width(l, gap)).collect();
        let total: i32 = widths.iter().sum();
        if total <= 0 || total > sw {
            return false;
        }
        // (where the first name of the first round lies: left of the screen's edge, by less than a round; the chosen one is then at `r.x`, moved as the pages are)
        let before: i32 = widths[..tabs.index.min(n)].iter().sum();
        let left = (r.x + tabs.header_shift(labels, gap, now) - before).rem_euclid(total) - total;
        for half in 0..2 {
            let mut sub = Frame::new((sw as u32, self.size.1 as u32), (self.insets.0 as u32, self.insets.1 as u32), self.theme).at(now);
            sub.visible = Some(Rect::new(0, 0, sw, PIECE));
            sub.wallpaper = self.wallpaper;
            let from = half * sw;
            let (mut x, mut i) = (0, 0);
            while x < from + sw {
                let w = widths[i % n];
                if x + w > from {
                    let t = Rect::new(x - from, 0, w, r.h);
                    sub.paint(|p, h, s| (p.tab)(h, s, area(t), paint::Str::new(labels[i % n]), (i % n == tabs.index) as u32));
                }
                x += w;
                i += 1;
            }
            self.subs.push(Scrolled { at: Rect::new(0, r.y, sw, r.h), top: r.y, left: left + from, key: NAMES_KEY + half as u32, list: sub.list, holes: Vec::new(), paged: false });
        }
        let mut names = Vec::new();
        let (mut x, mut i) = (left, 0);
        while x < sw {
            let w = widths[i % n];
            if x + w > 0 {
                names.push((Rect::new(x - gap / 2, r.y, w, r.h), i % n));
            }
            x += w;
            i += 1;
        }
        *tabs.drawn.names.borrow_mut() = (Rect::new(0, r.y, sw, r.h), names);
        true
    }

    /// The pages of the tabs, over `area` (the window's whole width, under the names): `draw` is called for the chosen tab and, while the pages move, for the
    /// one beside it. It draws that tab with [`scrolled`](Self::scrolled), at the same place for each: the toolkit puts the pieces where the page is.
    pub fn pivot(&mut self, area: Rect, tabs: &Tabs, mut draw: impl FnMut(&mut Frame, usize)) {
        let (base, now) = (self.parts_seen, self.now);
        let mut used = 0;
        self.moving_pages = tabs.moving(now);
        for (tab, left) in tabs.showing(now) {
            // (each tab's pieces are known by its number, not by the order they are drawn in: a page that changes places keeps them)
            let part = base + tab as u32;
            self.parts_seen = part;
            self.slide = Some((area, left));
            let before = (self.drops.len(), self.sideways.len());
            self.on_screen_only = tab != tabs.index;
            draw(self, tab);
            self.on_screen_only = false;
            if tab == tabs.index {
                *tabs.drawn.held.borrow_mut() = self.sideways[before.1..].to_vec();
            } else {
                // (the page beside cannot be touched)
                self.drops.truncate(before.0);
                self.sideways.truncate(before.1);
            }
            used = used.max(self.parts_seen.max(part + 1));
        }
        self.slide = None;
        self.moving_pages = false;
        // (none that is not there yet while something moves: drawing it would take time from the moving pictures; it comes when the page has settled)
        let (moving, before) = (tabs.moving(now), tabs.drawn.there.get());
        let mut there = tabs.showing(now).fold(0u32, |m, (t, _)| m | 1 << t.min(31));
        // the pages on both sides are drawn ahead, off the screen, so that a swipe only has to move them (drawing one as the finger sets off froze the swipe
        // for a sixth of a second)
        if self.layered && tabs.count > 1 {
            for (tab, side) in [((tabs.index + 1) % tabs.count, 1), ((tabs.index + tabs.count - 1) % tabs.count, -1)] {
                if tabs.showing(now).any(|(t, _)| t == tab) || (side < 0 && tabs.count == 2) || (moving && before & 1 << tab.min(31) == 0) {
                    continue;
                }
                // (in a frame of its own, of which only the pieces are kept: nothing of it is drawn on the page, touched or typed in)
                let mut next = Frame::new((self.size.0 as u32, self.size.1 as u32), (self.insets.0 as u32, self.insets.1 as u32), self.theme).at(now).layered();
                next.wallpaper = self.wallpaper;
                next.known = self.known.clone();
                next.parts_seen = base + tab as u32;
                next.slide = Some((area, side * area.w));
                next.on_screen_only = true;
                draw(&mut next, tab);
                // (an app has only so many windows: a page that would take the last of them is drawn when it comes)
                if self.subs.len() + next.subs.len() <= AHEAD_PARTS {
                    self.subs.append(&mut next.subs);
                    there |= 1 << tab.min(31);
                }
            }
        }
        tabs.drawn.there.set(there);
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
        let area = Rect::new(0, 200, 1000, 1500);
        let labels = ["One", "Two", "Three"];
        let gap = header_gap(r);
        let mut t = Tabs::new(3);
        let mut f = Frame::new((1000, 2000), (0, 0), Theme::default());
        f.tabs(r, &labels, &t);
        let tap = |t: &mut Tabs, x: i32, now: u64| {
            t.pointer(area, 1, Phase::Down, x, 150, now);
            t.pointer(area, 1, Phase::Up, x, 150, now + 2)
        };
        assert_eq!(tap(&mut t, r.x + 5, 0), TabTouch::None, "it shows already");
        assert_eq!(tap(&mut t, r.x + header_width("One", gap) + 5, 10), TabTouch::Changed);
        assert_eq!(t.index, 1);
        // the names start where they stood and end with the new one first
        assert_eq!(t.header_shift(&labels, gap, 12), header_width("One", gap));
        assert_eq!(t.header_shift(&labels, gap, 12 + SETTLE_TICKS), 0);
        // dragging the names turns the page too
        t.pointer(area, 1, Phase::Down, 800, 150, 100);
        assert_eq!(t.pointer(area, 1, Phase::Move, 300, 150, 150), TabTouch::Drag);
        assert_eq!(t.pointer(area, 1, Phase::Up, 300, 150, 160), TabTouch::Changed);
        assert_eq!(t.index, 2);
    }

    #[test]
    fn what_moves_sideways_on_a_page_keeps_its_finger() {
        let area = Rect::new(0, 200, 1000, 1500);
        let mut t = Tabs::new(2);
        let mut f = Frame::new((1000, 2000), (0, 0), Theme::default()).layered();
        let mut scroll = [Scroll::new(), Scroll::new()];
        f.pivot(area, &t, |f, tab| {
            f.scrolled(area, &mut scroll[tab], 800, |f, top| f.slider(Rect::new(40, top + 400, 920, 60), 50));
        });
        // on the slider's row, even beside the thin line, the page stays
        let row = f.sideways_areas().first().copied().expect("the slider is known");
        for y in [row.y + 2, row.y + row.h / 2, row.y + row.h - 2] {
            t.pointer(area, 1, Phase::Down, 500, y, 0);
            assert_eq!(t.pointer(area, 1, Phase::Move, 100, y, 10), TabTouch::None);
            t.pointer(area, 1, Phase::Up, 100, y, 20);
        }
        // anywhere else it turns
        t.pointer(area, 1, Phase::Down, 500, row.y + row.h + 100, 30);
        assert_eq!(t.pointer(area, 1, Phase::Move, 100, row.y + row.h + 100, 40), TabTouch::Drag);
        // and two fingers turn nothing
        t.pointer(area, 1, Phase::Cancel, 100, 0, 50);
        t.pointer(area, 1, Phase::Down, 500, 1500, 100);
        t.pointer(area, 2, Phase::Down, 600, 1500, 101);
        assert_eq!(t.pointer(area, 1, Phase::Move, 100, 1500, 110), TabTouch::None);
    }

    #[test]
    fn the_pages_on_both_sides_wait_drawn_off_the_screen() {
        let area = Rect::new(0, 200, 1000, 1500);
        let mut t = Tabs::new(3);
        let mut scroll = [Scroll::new(), Scroll::new(), Scroll::new()];
        let mut draw = |t: &Tabs, now: u64| {
            let mut f = Frame::new((1000, 2000), (0, 0), Theme::default()).at(now).layered();
            f.pivot(area, t, |f, tab| f.scrolled(area, &mut scroll[tab], 5000, |f, top| f.slider(Rect::new(40, top + 40, 920, 60), 50)));
            let (list, parts) = f.into_parts();
            (list, parts.into_iter().map(|p| (p.key, p.left, metallium_draw::wire::encode(&p.list).unwrap_or_default())).collect::<alloc::vec::Vec<_>>())
        };
        let (_, idle) = draw(&t, 0);
        let lefts = |p: &[(u32, i32, alloc::vec::Vec<u8>)], tab: u32| p.iter().filter(|p| p.0 >> 16 == tab).map(|p| p.1).collect::<alloc::vec::Vec<_>>();
        assert!(!lefts(&idle, 0).is_empty() && lefts(&idle, 0).iter().all(|&l| l == 0));
        assert!(!lefts(&idle, 1).is_empty() && lefts(&idle, 1).iter().all(|&l| l == 1000), "the next one waits to the right");
        assert!(!lefts(&idle, 2).is_empty() && lefts(&idle, 2).iter().all(|&l| l == -1000), "the one before to the left");
        assert!(idle.len() <= AHEAD_PARTS);
        // as a swipe sets off, every piece on the screen's height is the one that was waiting: it is only moved
        t.pointer(area, 1, Phase::Down, 800, 900, 10);
        assert_eq!(t.pointer(area, 1, Phase::Move, 500, 900, 12), TabTouch::Drag);
        let (_, swiping) = draw(&t, 12);
        for p in swiping.iter().filter(|p| p.0 >> 16 == 1) {
            assert!(idle.iter().any(|q| q.0 == p.0 && q.2 == p.2), "a piece of the page coming in is drawn anew");
        }
    }

    #[test]
    fn a_search_finds_every_word_whatever_the_capitals() {
        assert!(matches("", "anything"));
        assert!(matches("WIFI net", "Network and Wifi"));
        assert!(!matches("wifi blue", "Network and Wifi"));
    }
}
