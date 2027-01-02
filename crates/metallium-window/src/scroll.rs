//! Scrolling (`ui::Scroll`): content taller than its place moves with the finger, keeps going after a flick and slows down, gives a little at its ends and springs back;
//! a short thin bar at the side shows where in the content the view is while it moves. A touch that does not move is a tap on the content.
//!
//! A view keeps a [`Scroll`] per scrolling part, gives it the part's touches ([`Scroll::pointer`]: a tap comes back in content coordinates) and draws the content with
//! [`crate::ui::Frame::scrolled`]; while it moves, `View::animating` says so ([`Scroll::moving`]) and the view is drawn every tick.
//!
//! Time is in ticks of 10 ms (`Frame::now`).

/// How far a finger moves before a touch is a scroll and not a tap (pixels), how much a flick slows each tick (of 1000), how slow it stops (sixteenths of a pixel a
/// tick), how long the content takes to spring back from beyond an end, and how long the bar stays after the content stops (ticks).
const SLOP: i32 = 24;
const FRICTION: i32 = 975;
/// A flick goes this much faster than the finger did (of 1000), and one that follows another in the same direction while the content still moves adds the speed it had
/// left: quick flicks one after another go further each time.
const FLING: i32 = 1300;
const STOP: i32 = 8;
/// How much of the way to the finger the content goes each tick while it drags, and at least once each time it is drawn (of 1000).
const FOLLOW: i32 = 700;
const SPRING_TICKS: u64 = 22;
const BAR_TICKS: u64 = 60;
/// How far the content may be pulled beyond an end: what the finger moves past it, times this (of 1000), at most a fifth of the view.
const GIVE: i32 = 400;

/// What a touch on a scrolling part was.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Touch {
    /// Not on it, or nothing to say.
    None,
    /// A finger went down at (x, y) of the content: light what is there (it may still become a scroll).
    Down(i32, i32),
    /// The finger moved: it scrolls (anything lit goes dark).
    Scrolling,
    /// A tap at (x, y) of the content.
    Tap(i32, i32),
}

/// An `Option` with a layout both the app and the toolkit image agree on.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Opt<T: Copy + Default> {
    on: bool,
    v: T,
}

impl<T: Copy + Default> Opt<T> {
    fn some(v: T) -> Opt<T> {
        Opt { on: true, v }
    }
    fn none() -> Opt<T> {
        Opt::default()
    }
    fn get(&self) -> Option<T> {
        self.on.then_some(self.v)
    }
    fn is_some(&self) -> bool {
        self.on
    }
    fn is_none(&self) -> bool {
        !self.on
    }
    fn is_some_and(&self, f: impl FnOnce(T) -> bool) -> bool {
        self.on && f(self.v)
    }
    fn take(&mut self) -> Option<T> {
        let v = self.get();
        self.on = false;
        v
    }
    fn as_mut(&mut self) -> Option<&mut T> {
        self.on.then_some(&mut self.v)
    }
}

/// A place a dragging finger was: (tick, y).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Trail(u64, i32);

/// Springing back: from what offset, since when.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Spring(i32, u64);

/// A [`Touch`] as it crosses from the toolkit image.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TouchOut {
    kind: u32,
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Drag {
    id: u8,
    /// Where it went down (the view's coordinates) and the offset then.
    y0: i32,
    x0: i32,
    off0: i32,
    moved: bool,
    /// Where the finger wants the content (the offset it would have if it followed exactly): the content eases toward it every tick, so touch reports that
    /// come unevenly (a gap of 40 ms, then two together) do not make it move unevenly.
    aim: i32,
    /// Its last places: (tick, y).
    trail: [Trail; 6],
    n: usize,
}

/// A scrolling part's state.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Scroll {
    /// How far the content is moved up (pixels: 0 shows its top), and how far it may be.
    offset: i32,
    view: i32,
    content: i32,
    /// A flick's speed (sixteenths of a pixel a tick, positive: the content moves up), and when it was last stepped.
    v: i32,
    last: u64,
    drag: Opt<Drag>,
    /// The flick's speed when a finger stopped it (given back if the finger flicks on the same way).
    carry: i32,
    /// Springing back from beyond an end: from what offset, since when.
    spring: Opt<Spring>,
    /// When the content last moved (the bar shows a while after).
    moved_at: u64,
    /// Kept at the end while content is added (a log, a chat): the end is where it starts, and where it stays while the user is there.
    pub stick_to_end: bool,
}

impl Scroll {
    pub fn new() -> Scroll {
        Scroll::default()
    }
    /// One that starts at the end of the content and stays there as it grows, unless the user scrolls away.
    pub fn at_end() -> Scroll {
        Scroll { stick_to_end: true, offset: i32::MAX / 4, ..Scroll::default() }
    }

    pub fn offset(&self) -> i32 {
        // (a flick and the spring back go on between the ticks: at the screen's 60 pictures a second, whole ticks alone are one step, then two)
        if let Some(Spring(from, t0)) = self.spring.get() {
            let k = crate::anim::progress(self.last, t0, SPRING_TICKS);
            return from + (from.clamp(0, self.max()) - from) * crate::ui::ease_out(k) / 1000;
        }
        if self.v != 0 && self.drag.is_none() {
            return (self.offset + self.v / 16 * crate::anim::past(self.last) / 1000).clamp(0, self.max());
        }
        self.offset
    }

    /// Put the content at `offset` (a picker's column going to a row).
    pub(crate) fn set_offset(&mut self, offset: i32) {
        self.offset = offset;
    }

    /// No finger, no flick, no spring: it stays where it is.
    pub(crate) fn is_still(&self) -> bool {
        self.drag.is_none() && self.v == 0 && self.spring.is_none()
    }

    /// A finger is on it.
    pub(crate) fn held(&self) -> bool {
        self.drag.is_some()
    }
    fn max(&self) -> i32 {
        (self.content - self.view).max(0)
    }
    /// Whether the view is at the end of the content (within a pixel or two).
    pub fn is_at_end(&self) -> bool {
        self.offset >= self.max() - 2
    }

    /// The part is `view` high and its content `content` high (called by `Frame::scrolled` each drawing).
    pub fn set_bounds(&mut self, view: i32, content: i32) {
        (crate::paint::current().scroll_set_bounds)(self, view, content)
    }

    fn set_bounds_impl(&mut self, view: i32, content: i32) {
        let stick = self.stick_to_end && self.drag.is_none() && self.v == 0 && (self.offset >= self.max() - 2 || self.offset > i32::MAX / 8);
        self.view = view.max(0);
        self.content = content.max(0);
        if stick {
            self.offset = self.max();
        } else if self.drag.is_none() && self.spring.is_none() && self.v == 0 {
            self.offset = self.offset.clamp(0, self.max());
        }
    }

    /// Show the content from `y` to `y + h` (a field being typed in, a chosen item), moving as little as needed.
    pub fn reveal(&mut self, y: i32, h: i32) {
        (crate::paint::current().scroll_reveal)(self, y, h)
    }

    fn reveal_impl(&mut self, y: i32, h: i32) {
        if y < self.offset {
            self.offset = y.max(0);
        } else if y + h > self.offset + self.view {
            self.offset = (y + h - self.view).min(self.max());
        }
    }

    /// Whether it moves (a finger dragging it, a flick, springing back): draw again next tick. While a finger drags it the content follows it every tick
    /// whatever `View::pointer` answered, so a view cannot forget to redraw.
    pub fn moving(&self, now: u64) -> bool {
        self.drag.is_some_and(|d| d.moved) || self.v != 0 || self.spring.is_some() || (self.drag.is_none() && now < self.moved_at + BAR_TICKS && self.moved_at > 0)
    }

    /// How far the bar at the side shows (0 to 255): while it moves, then fading.
    pub fn bar_alpha(&self, now: u64) -> u32 {
        if self.content <= self.view {
            return 0;
        }
        if self.drag.is_some_and(|d| d.moved) || self.v != 0 || self.spring.is_some() {
            return 255;
        }
        let since = now.saturating_sub(self.moved_at);
        if self.moved_at == 0 || since >= BAR_TICKS {
            0
        } else {
            (255 * (BAR_TICKS - since) / BAR_TICKS) as u32
        }
    }

    /// Where the bar is, for a part at `r` (its own coordinates as `r`'s): a thin capsule along the right edge, as long as the part's share of the content.
    pub fn bar(&self, r: metallium_draw::Rect) -> metallium_draw::Rect {
        let len = (r.h as i64 * r.h as i64 / self.content.max(1) as i64).max(48).min(r.h as i64) as i32;
        let room = r.h - len;
        let at = if self.max() > 0 { (self.offset.clamp(0, self.max()) as i64 * room as i64 / self.max() as i64) as i32 } else { 0 };
        metallium_draw::Rect::new(r.x + r.w - 10, r.y + at, 6, len)
    }

    /// The part moves on to `now`: a flick slows, content beyond an end springs back.
    pub fn update(&mut self, now: u64) {
        (crate::paint::current().scroll_update)(self, now)
    }

    fn update_impl(&mut self, now: u64) {
        if self.last == 0 || now < self.last {
            self.last = now;
        }
        let steps = (now - self.last).min(200);
        self.last = now;
        if let Some(Spring(from, t0)) = self.spring.get() {
            let target = from.clamp(0, self.max());
            let k = ((now.saturating_sub(t0)) * 1000 / SPRING_TICKS).min(1000) as i32;
            self.offset = from + (target - from) * crate::ui::ease_out(k) / 1000;
            self.moved_at = now;
            if k >= 1000 {
                self.spring = Opt::none();
            }
            return;
        }
        if let Some(mut d) = self.drag.get().filter(|d| d.moved) {
            // (a step even within the same tick: a drawing right after the finger moved, with no step to take, showed the place it had left)
            for _ in 0..steps.max(1) {
                let diff = d.aim - self.offset;
                if diff.abs() <= 2 {
                    self.offset = d.aim;
                    break;
                }
                self.offset += diff * FOLLOW / 1000;
            }
            d.moved = true;
            self.drag = Opt::some(d);
            self.moved_at = now;
            return;
        }
        if self.v == 0 || self.drag.is_some() {
            return;
        }
        for _ in 0..steps {
            self.offset += self.v / 16;
            self.v = self.v * FRICTION / 1000;
            if self.offset < 0 || self.offset > self.max() {
                // (a flick that reaches an end stops there)
                self.offset = self.offset.clamp(0, self.max());
                self.v = 0;
            }
            if self.v.abs() < STOP {
                self.v = 0;
                break;
            }
        }
        self.moved_at = now;
    }

    /// A finger (`id`) on the part at `r`, in the view's coordinates (what `View::pointer` has); `now` the tick.
    pub fn pointer(&mut self, r: metallium_draw::Rect, id: u8, phase: metallium_window_proto::Phase, x: i32, y: i32, now: u64) -> Touch {
        use metallium_window_proto::Phase;
        let phase = match phase {
            Phase::Down => 0,
            Phase::Move => 1,
            Phase::Up => 2,
            Phase::Cancel => 3,
            _ => return Touch::None,
        };
        // (a finger that stops a flick finds the content where it is seen)
        if phase == 0 && self.v != 0 {
            self.offset = self.offset();
        }
        let at = crate::paint::Area { x: r.x, y: r.y, w: r.w, h: r.h };
        let t = (crate::paint::current().scroll_pointer)(self, at, id as u32, phase, x, y, now);
        match t.kind {
            1 => Touch::Down(t.x, t.y),
            2 => Touch::Scrolling,
            3 => Touch::Tap(t.x, t.y),
            _ => Touch::None,
        }
    }

    fn pointer_impl(&mut self, r: metallium_draw::Rect, id: u8, phase: metallium_window_proto::Phase, x: i32, y: i32, now: u64) -> Touch {
        use metallium_window_proto::Phase;
        match phase {
            Phase::Down => {
                if !r.contains(x, y) || self.drag.is_some() {
                    return Touch::None;
                }
                // (a finger on a moving list stops it, and is not a tap)
                let stopped = self.v != 0;
                self.carry = self.v;
                self.v = 0;
                if let Some(Spring(from, t0)) = self.spring.take() {
                    let k = ((now.saturating_sub(t0)) * 1000 / SPRING_TICKS).min(1000) as i32;
                    self.offset = from + (from.clamp(0, self.max()) - from) * crate::ui::ease_out(k) / 1000;
                }
                self.last = now;
                self.drag = Opt::some(Drag { id, y0: y, x0: x, off0: self.offset, moved: stopped, aim: self.offset, trail: [Trail(now, y); 6], n: 1 });
                if stopped { Touch::Scrolling } else { Touch::Down(x - r.x, y - r.y + self.offset) }
            }
            Phase::Move => {
                let Some(mut d) = self.drag.get().filter(|d| d.id == id) else { return Touch::None };
                if !d.moved && ((y - d.y0).abs() > SLOP || (x - d.x0).abs() > SLOP) {
                    d.moved = true;
                    // (from where it is now: no jump of the slop)
                    d.y0 = y;
                    d.off0 = self.offset;
                }
                d.trail[d.n % 6] = Trail(now, y);
                d.n += 1;
                self.drag = Opt::some(d);
                if !d.moved {
                    return Touch::None;
                }
                let want = d.off0 + (d.y0 - y);
                // (beyond an end it gives less, and only so far)
                let give = |past: i32| (past * GIVE / 1000).min(self.view / 5);
                let aim = if want < 0 { -give(-want) } else if want > self.max() { self.max() + give(want - self.max()) } else { want };
                if let Some(d) = self.drag.as_mut() {
                    d.aim = aim;
                }
                self.moved_at = now;
                Touch::Scrolling
            }
            Phase::Up | Phase::Cancel => {
                let Some(d) = self.drag.get().filter(|d| d.id == id) else { return Touch::None };
                self.drag = Opt::none();
                self.last = now;
                // (the content has the finger's place now: what it still had to catch up is a few pixels)
                if d.moved {
                    self.offset = d.aim;
                }
                if self.offset < 0 || self.offset > self.max() {
                    self.spring = Opt::some(Spring(self.offset, now));
                    return Touch::Scrolling;
                }
                if !d.moved {
                    return if phase == Phase::Up && r.contains(x, y) { Touch::Tap(x - r.x, y - r.y + self.offset) } else { Touch::None };
                }
                // a flick: the speed of the last few ticks of the finger
                let n = d.n.min(6);
                let oldest = (0..n).map(|k| d.trail[(d.n - 1 - k) % 6]).filter(|t| now.saturating_sub(t.0) <= 8).last();
                self.v = match oldest {
                    Some(Trail(t, oy)) if now > t => ((oy - y) * 16 / (now - t) as i32) * FLING / 1000,
                    _ => 0,
                };
                if self.v != 0 && (self.v > 0) == (self.carry > 0) {
                    self.v += self.carry;
                }
                self.carry = 0;
                self.v = self.v.clamp(-16 * 500, 16 * 500);
                if self.v.abs() < STOP * 4 {
                    self.v = 0;
                }
                self.moved_at = now;
                Touch::Scrolling
            }
            _ => Touch::None,
        }
    }
}

// The physics as the table has it: these run from the toolkit image.
pub(crate) extern "C" fn set_bounds(s: &mut Scroll, view: i32, content: i32) {
    s.set_bounds_impl(view, content)
}

pub(crate) extern "C" fn reveal(s: &mut Scroll, y: i32, h: i32) {
    s.reveal_impl(y, h)
}

pub(crate) extern "C" fn update(s: &mut Scroll, now: u64) {
    s.update_impl(now)
}

pub(crate) extern "C" fn pointer(s: &mut Scroll, at: crate::paint::Area, id: u32, phase: u32, x: i32, y: i32, now: u64) -> TouchOut {
    use metallium_window_proto::Phase;
    let phase = match phase {
        0 => Phase::Down,
        1 => Phase::Move,
        2 => Phase::Up,
        _ => Phase::Cancel,
    };
    let (kind, x, y) = match s.pointer_impl(metallium_draw::Rect::new(at.x, at.y, at.w, at.h), id as u8, phase, x, y, now) {
        Touch::None => (0, 0, 0),
        Touch::Down(x, y) => (1, x, y),
        Touch::Scrolling => (2, 0, 0),
        Touch::Tap(x, y) => (3, x, y),
    };
    TouchOut { kind, x, y }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metallium_draw::Rect;
    use metallium_window_proto::Phase;

    const R: Rect = Rect { x: 0, y: 100, w: 500, h: 1000 };

    fn list() -> Scroll {
        let mut s = Scroll::new();
        s.set_bounds(1000, 5000);
        s
    }

    #[test]
    fn it_moves_while_a_finger_drags_it_so_the_view_is_drawn_without_asking() {
        let mut s = list();
        assert!(!s.moving(10));
        let _ = s.pointer(R, 1, Phase::Down, 50, 500, 10);
        assert!(!s.moving(11), "a finger that has not moved is a tap in the making");
        let _ = s.pointer(R, 1, Phase::Move, 50, 450, 12);
        assert!(s.moving(13));
    }

    #[test]
    fn a_touch_that_stays_is_a_tap_on_the_content_and_one_that_moves_scrolls() {
        let mut s = list();
        assert_eq!(s.pointer(R, 1, Phase::Down, 50, 300, 10), Touch::Down(50, 200));
        assert_eq!(s.pointer(R, 1, Phase::Move, 52, 310, 11), Touch::None, "inside the slop");
        assert_eq!(s.pointer(R, 1, Phase::Up, 52, 310, 12), Touch::Tap(52, 210));
        assert_eq!(s.offset(), 0);
        // a drag moves the content with the finger, from where the slop ended
        s.pointer(R, 1, Phase::Down, 50, 800, 20);
        s.pointer(R, 1, Phase::Move, 50, 750, 21);
        assert_eq!(s.pointer(R, 1, Phase::Move, 50, 450, 22), Touch::Scrolling);
        // (the content eases toward the finger tick by tick: a few ticks and it is there)
        let early = s.offset();
        s.update(23);
        assert!(s.offset() > early && s.offset() < 300, "eases: {} then {}", early, s.offset());
        s.update(40);
        assert_eq!(s.offset(), 300);
        // held still, then lifted: no flick
        s.pointer(R, 1, Phase::Move, 50, 450, 40);
        s.pointer(R, 1, Phase::Up, 50, 450, 50);
        s.update(60);
        assert_eq!(s.offset(), 300);
        // now a tap is at the content's place under it
        s.pointer(R, 2, Phase::Down, 10, 200, 100);
        assert_eq!(s.pointer(R, 2, Phase::Up, 10, 200, 101), Touch::Tap(10, 400));
        assert_eq!(s.pointer(R, 3, Phase::Down, 10, 50, 102), Touch::None, "outside the part");
    }

    #[test]
    fn a_flick_goes_on_slows_and_stops_at_the_end() {
        let mut s = list();
        s.pointer(R, 1, Phase::Down, 50, 900, 10);
        for (k, y) in [(11, 860), (12, 800), (13, 740), (14, 680)] {
            s.pointer(R, 1, Phase::Move, 50, y, k);
        }
        s.pointer(R, 1, Phase::Up, 50, 680, 14);
        let at_up = s.offset();
        assert!(s.moving(14));
        s.update(30);
        let later = s.offset();
        assert!(later > at_up + 200, "{at_up} {later}");
        // (the next 16 ticks: less far)
        s.update(46);
        let (a, b) = (later - at_up, s.offset() - later);
        assert!(b < a, "slower: {a} then {b}");
        // a second flick the same way while it still moves goes faster than the first
        let flick = |s: &mut Scroll, t: u64| {
            s.pointer(R, 1, Phase::Down, 50, 900, t);
            s.pointer(R, 1, Phase::Move, 50, 860, t + 1);
            s.pointer(R, 1, Phase::Move, 50, 820, t + 2);
            s.pointer(R, 1, Phase::Up, 50, 820, t + 2);
        };
        let mut one = list();
        flick(&mut one, 10);
        let mut two = list();
        flick(&mut two, 10);
        two.update(14);
        flick(&mut two, 14);
        let (o1, o2) = (one.offset(), two.offset());
        one.update(40);
        two.update(44);
        assert!(two.offset() - o2 > one.offset() - o1, "{} {}", two.offset() - o2, one.offset() - o1);
        // a stronger flick reaches the end and stops there
        let mut s = list();
        s.pointer(R, 1, Phase::Down, 50, 1000, 10);
        s.pointer(R, 1, Phase::Move, 50, 900, 11);
        s.pointer(R, 1, Phase::Move, 50, 200, 12);
        s.pointer(R, 1, Phase::Up, 50, 200, 12);
        s.update(400);
        assert_eq!(s.offset(), 4000);
        assert!(!s.moving(400 + BAR_TICKS + 1));
        // a finger stops a moving list, and that touch is not a tap
        let mut s = list();
        s.pointer(R, 1, Phase::Down, 50, 900, 10);
        s.pointer(R, 1, Phase::Move, 50, 850, 11);
        s.pointer(R, 1, Phase::Move, 50, 750, 12);
        s.pointer(R, 1, Phase::Up, 50, 750, 12);
        s.update(15);
        assert_eq!(s.pointer(R, 2, Phase::Down, 50, 500, 15), Touch::Scrolling);
        let held = s.offset();
        s.update(40);
        assert_eq!(s.offset(), held);
        assert_eq!(s.pointer(R, 2, Phase::Up, 50, 500, 41), Touch::Scrolling);
    }

    #[test]
    fn beyond_an_end_it_gives_a_little_and_springs_back() {
        let mut s = list();
        s.pointer(R, 1, Phase::Down, 50, 300, 10);
        s.pointer(R, 1, Phase::Move, 50, 340, 11);
        s.pointer(R, 1, Phase::Move, 50, 840, 12);
        s.update(20);
        let o = s.offset();
        assert!(o < 0 && o >= -200, "gives, less than the finger and at most a fifth of the view: {o}");
        s.pointer(R, 1, Phase::Up, 50, 840, 21);
        assert!(s.moving(21));
        s.update(21 + SPRING_TICKS / 2);
        assert!(s.offset() < 0 && s.offset() > o);
        s.update(21 + SPRING_TICKS);
        assert_eq!(s.offset(), 0);
        // nothing to scroll: it still gives and comes back, and shows no bar
        let mut s = Scroll::new();
        s.set_bounds(1000, 600);
        assert_eq!(s.bar_alpha(0), 0);
        s.pointer(R, 1, Phase::Down, 50, 300, 10);
        s.pointer(R, 1, Phase::Move, 50, 200, 11);
        s.pointer(R, 1, Phase::Move, 50, 100, 12);
        s.update(20);
        assert!(s.offset() > 0);
        s.pointer(R, 1, Phase::Up, 50, 100, 21);
        s.update(100);
        assert_eq!(s.offset(), 0);
    }

    #[test]
    fn a_log_stays_at_its_end_until_the_user_scrolls_away_and_the_bar_shows_where() {
        let mut s = Scroll::at_end();
        s.set_bounds(1000, 600);
        assert_eq!(s.offset(), 0);
        s.set_bounds(1000, 3000);
        assert_eq!(s.offset(), 2000, "at the end");
        s.set_bounds(1000, 3500);
        assert_eq!(s.offset(), 2500, "stays there as it grows");
        // scrolled back: it stays where the user put it
        s.pointer(R, 1, Phase::Down, 50, 300, 10);
        s.pointer(R, 1, Phase::Move, 50, 340, 11);
        s.pointer(R, 1, Phase::Move, 50, 640, 12);
        s.pointer(R, 1, Phase::Move, 50, 640, 40);
        s.pointer(R, 1, Phase::Up, 50, 640, 50);
        assert_eq!(s.offset(), 2200);
        s.set_bounds(1000, 4000);
        assert_eq!(s.offset(), 2200);
        // the bar: its length the view's share, at the top for offset 0 and at the bottom at the end; it fades after the content stops
        let b = s.bar(R);
        assert!(b.h == 1000 * 1000 / 4000 && b.y > R.y && b.bottom() < R.bottom());
        assert_eq!(s.bar_alpha(50), 255 * (BAR_TICKS as u32 - 0) / BAR_TICKS as u32);
        assert!(s.bar_alpha(50 + BAR_TICKS / 2) < 200);
        assert_eq!(s.bar_alpha(50 + BAR_TICKS), 0);
        // reveal: just enough to show it
        s.reveal(3900, 100);
        assert_eq!(s.offset(), 3000);
        s.reveal(100, 50);
        assert_eq!(s.offset(), 100);
    }
}
