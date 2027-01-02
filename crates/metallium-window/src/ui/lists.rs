//! What lists and pictures do under a finger: a row swiped open for its actions, several rows chosen at once, rows dragged into another order, a grid, a
//! strip that scrolls sideways, and a picture pinched to zoom. Each is a little state the app keeps, fed with its touches and asked where to draw.
use super::*;
use metallium_draw::ImageId;
use metallium_window_proto::Phase;

/// How long a row takes to slide open or shut, in ticks.
const SLIDE_TICKS: u64 = 15;
/// How far a finger goes before it is a drag, and which way it drags is decided.
const SLOP: i32 = 24;

/// The one row of a list that is swiped open to show its actions. Open it from `View::swipe` (a swipe left on a row), close it on anything else.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SwipeRow {
    row: Option<usize>,
    /// The row that is closing, if one is.
    was: Option<usize>,
    t0: u64,
}

impl SwipeRow {
    pub fn open(&mut self, row: usize, now: u64) {
        if self.row != Some(row) {
            (self.was, self.row, self.t0) = (self.row, Some(row), now);
        }
    }
    pub fn close(&mut self, now: u64) {
        if self.row.is_some() {
            (self.was, self.row, self.t0) = (self.row, None, now);
        }
    }
    pub fn opened(&self) -> Option<usize> {
        self.row
    }
    pub fn animating(&self, now: u64) -> bool {
        (self.row.is_some() || self.was.is_some()) && now < self.t0 + SLIDE_TICKS
    }
    /// How far row `row`, `h` high with `actions` actions, is pushed left at tick `now`.
    pub fn offset(&self, row: usize, h: i32, actions: usize, now: u64) -> i32 {
        let full = h * actions as i32;
        let t = ease_out((now.saturating_sub(self.t0) * 1000 / SLIDE_TICKS).min(1000) as i32);
        if self.row == Some(row) {
            full * t / 1000
        } else if self.was == Some(row) {
            full * (1000 - t) / 1000
        } else {
            0
        }
    }
}

/// Action `i` of `n` at the right of the row `r`.
pub fn action_rect(r: Rect, n: usize, i: usize) -> Rect {
    Rect::new(r.x + r.w - (n - i) as i32 * r.h, r.y, r.h, r.h)
}

/// The action of an open row at (x, y).
pub fn action_at(r: Rect, n: usize, x: i32, y: i32) -> Option<usize> {
    (0..n).find(|&i| action_rect(r, n, i).contains(x, y))
}

/// Several things of a list chosen at once. Usually started by a long press (`View::long_press`); while it is on, a tap chooses or lets go.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Selection {
    chosen: Vec<usize>,
    active: bool,
}

impl Selection {
    /// Begin choosing, with `i`.
    pub fn start(&mut self, i: usize) {
        self.active = true;
        self.chosen = alloc::vec![i];
    }
    /// Whether choosing is on.
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn toggle(&mut self, i: usize) {
        match self.chosen.binary_search(&i) {
            Ok(at) => {
                self.chosen.remove(at);
            }
            Err(at) => self.chosen.insert(at, i),
        }
    }
    pub fn contains(&self, i: usize) -> bool {
        self.chosen.binary_search(&i).is_ok()
    }
    /// What is chosen, in the list's order.
    pub fn items(&self) -> &[usize] {
        &self.chosen
    }
    /// Done choosing.
    pub fn clear(&mut self) {
        *self = Selection::default();
    }
}

/// Where the handle a row is dragged by is: a square at the right of the row.
pub fn handle_rect(r: Rect) -> Rect {
    Rect::new(r.x + r.w - r.h, r.y, r.h, r.h)
}

/// A row of a list dragged by its handle to another place.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Reorder {
    /// The row held, where the finger went down and where it is.
    held: Option<(usize, i32, i32)>,
}

impl Reorder {
    pub fn down(&mut self, row: usize, y: i32) {
        self.held = Some((row, y, y));
    }
    pub fn moved(&mut self, y: i32) {
        if let Some(h) = &mut self.held {
            h.2 = y;
        }
    }
    pub fn held(&self) -> Option<usize> {
        self.held.map(|h| h.0)
    }
    /// The place the held row would go, in a list of `n` rows `h` high.
    fn target(&self, h: i32, n: usize) -> usize {
        let Some((from, y0, y)) = self.held else { return 0 };
        let to = from as i32 + (y - y0 + (y - y0).signum() * h / 2) / h.max(1);
        to.clamp(0, n as i32 - 1) as usize
    }
    /// The finger lifted: the row that moved and where to (`None`: it stays). Do it with [`reorder`].
    pub fn up(&mut self, h: i32, n: usize) -> Option<(usize, usize)> {
        let from = self.held?.0;
        let to = self.target(h, n);
        self.held = None;
        (to != from).then_some((from, to))
    }
    pub fn cancel(&mut self) {
        self.held = None;
    }
    /// How far from its own place row `i` is drawn: the held one follows the finger, those it passes make room.
    pub fn offset(&self, i: usize, h: i32, n: usize) -> i32 {
        let Some((from, y0, y)) = self.held else { return 0 };
        let to = self.target(h, n);
        if i == from {
            (y - y0).clamp(-(from as i32) * h, (n as i32 - 1 - from as i32) * h)
        } else if i > from && i <= to {
            -h
        } else if i < from && i >= to {
            h
        } else {
            0
        }
    }
}

/// Move the item at `from` to `to`.
pub fn reorder<T>(items: &mut Vec<T>, from: usize, to: usize) {
    if from < items.len() && to < items.len() {
        let x = items.remove(from);
        items.insert(to, x);
    }
}

/// Cells in rows of `cols`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grid {
    x: i32,
    y: i32,
    cols: usize,
    cell: (i32, i32),
    gap: i32,
}

impl Grid {
    /// `cols` cells across `w` from (x, y), `gap` apart, each `cell_h` high (0: as high as wide).
    pub fn new(x: i32, y: i32, w: i32, cols: usize, gap: i32, cell_h: i32) -> Grid {
        let cols = cols.max(1);
        let cw = (w - gap * (cols as i32 - 1)) / cols as i32;
        Grid { x, y, cols, cell: (cw, if cell_h > 0 { cell_h } else { cw }), gap }
    }
    pub fn cell(&self, i: usize) -> Rect {
        let (c, r) = ((i % self.cols) as i32, (i / self.cols) as i32);
        Rect::new(self.x + c * (self.cell.0 + self.gap), self.y + r * (self.cell.1 + self.gap), self.cell.0, self.cell.1)
    }
    /// The one of `n` cells at (x, y).
    pub fn at(&self, n: usize, x: i32, y: i32) -> Option<usize> {
        (0..n).find(|&i| self.cell(i).contains(x, y))
    }
    /// How high `n` cells come out.
    pub fn height(&self, n: usize) -> i32 {
        let rows = n.div_ceil(self.cols) as i32;
        (rows * (self.cell.1 + self.gap) - self.gap).max(0)
    }
}

/// Which way a drag turned out to go.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    Across,
    Down,
}

/// Tells a sideways drag from a scroll of the page: a finger that goes down on a strip inside a page that scrolls moves one or the other.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct DragAxis {
    from: (i32, i32),
    axis: Option<Axis>,
}

impl DragAxis {
    pub fn down(&mut self, x: i32, y: i32) {
        *self = DragAxis { from: (x, y), axis: None };
    }
    /// The finger is at (x, y): which way the drag goes, once it has gone far enough to tell.
    pub fn moved(&mut self, x: i32, y: i32) -> Option<Axis> {
        let (dx, dy) = ((x - self.from.0).abs(), (y - self.from.1).abs());
        if self.axis.is_none() && dx.max(dy) > SLOP {
            self.axis = Some(if dx > dy { Axis::Across } else { Axis::Down });
        }
        self.axis
    }
}

/// A [`Scroll`] that goes sideways, for a strip of things wider than the page ([`Frame::strip`]).
#[derive(Clone, Copy, Default)]
pub struct HScroll(Scroll);

impl HScroll {
    pub fn offset(&self) -> i32 {
        self.0.offset()
    }
    pub fn moving(&self, now: u64) -> bool {
        self.0.moving(now)
    }
    /// A finger in the strip drawn at `r`, as [`Scroll::pointer`] takes it: what it says is in the content's coordinates.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer(&mut self, r: Rect, id: u8, phase: Phase, x: i32, y: i32, now: u64) -> Touch {
        // (the page's scroller turned on its side: across is its down)
        match self.0.pointer(Rect::new(r.y, r.x, r.h, r.w), id, phase, y, x, now) {
            Touch::Down(x, y) => Touch::Down(y, x),
            Touch::Tap(x, y) => Touch::Tap(y, x),
            other => other,
        }
    }
}

/// A picture that two fingers pinch to zoom and one drags about; two taps zoom in and out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Zoom {
    /// In thousandths: 1000 fits the picture in its place.
    scale: i32,
    /// How far the picture's middle is from the place's.
    pan: (i32, i32),
    fingers: [Option<(u8, i32, i32)>; 2],
    /// Where and when the last tap was, and where the finger went down (to tell a tap from a drag).
    tap: Option<(u64, i32, i32)>,
    down: (i32, i32),
}

impl Default for Zoom {
    fn default() -> Zoom {
        Zoom { scale: 1000, pan: (0, 0), fingers: [None; 2], tap: None, down: (0, 0) }
    }
}

const ZOOM_MAX: i32 = 6000;
const DOUBLE_TAP_TICKS: u64 = 35;

fn distance(a: (u8, i32, i32), b: (u8, i32, i32)) -> i32 {
    ((a.1 - b.1) as i64 * (a.1 - b.1) as i64 + (a.2 - b.2) as i64 * (a.2 - b.2) as i64).isqrt().max(1) as i32
}

impl Zoom {
    pub fn zoomed(&self) -> bool {
        self.scale > 1000
    }
    pub fn reset(&mut self) {
        *self = Zoom::default();
    }
    /// Where a picture of `size` goes in the place `r`: fitted into it, then zoomed and moved. It is never moved further than keeps the place covered.
    pub fn rect(&self, r: Rect, size: (i32, i32)) -> Rect {
        let (iw, ih) = (size.0.max(1) as i64, size.1.max(1) as i64);
        let (fw, fh) = if r.w as i64 * ih <= r.h as i64 * iw { (r.w as i64, r.w as i64 * ih / iw) } else { (r.h as i64 * iw / ih, r.h as i64) };
        let (w, h) = ((fw * self.scale as i64 / 1000) as i32, (fh * self.scale as i64 / 1000) as i32);
        let limit = |p: i32, inner: i32, outer: i32| {
            let m = ((inner - outer) / 2).max(0);
            p.clamp(-m, m)
        };
        Rect::new(r.x + (r.w - w) / 2 + limit(self.pan.0, w, r.w), r.y + (r.h - h) / 2 + limit(self.pan.1, h, r.h), w, h)
    }
    /// A finger in the place `r`, the picture of `size`. True: it looks different.
    #[allow(clippy::too_many_arguments)]
    pub fn pointer(&mut self, r: Rect, size: (i32, i32), id: u8, phase: Phase, x: i32, y: i32, now: u64) -> bool {
        let before = *self;
        let slot = self.fingers.iter().position(|f| f.is_some_and(|f| f.0 == id));
        match (phase, slot) {
            (Phase::Down, None) if r.contains(x, y) => {
                if let Some(free) = self.fingers.iter().position(|f| f.is_none()) {
                    self.fingers[free] = Some((id, x, y));
                    self.down = (x, y);
                }
            }
            (Phase::Move, Some(i)) => {
                let old = self.fingers[i];
                self.fingers[i] = Some((id, x, y));
                let (Some(old), Some(new)) = (old, self.fingers[i]) else { return false };
                if let Some(other) = self.fingers[1 - i] {
                    // (the point between the fingers stays under them)
                    let scale = (self.scale as i64 * distance(new, other) as i64 / distance(old, other) as i64).clamp(1000, ZOOM_MAX as i64) as i32;
                    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
                    let (ox, oy) = ((old.1 + other.1) / 2, (old.2 + other.2) / 2);
                    let (nx, ny) = ((new.1 + other.1) / 2, (new.2 + other.2) / 2);
                    self.pan.0 = (nx - cx) - ((ox - cx - self.pan.0) as i64 * scale as i64 / self.scale as i64) as i32;
                    self.pan.1 = (ny - cy) - ((oy - cy - self.pan.1) as i64 * scale as i64 / self.scale as i64) as i32;
                    self.scale = scale;
                } else if self.zoomed() {
                    self.pan = (self.pan.0 + new.1 - old.1, self.pan.1 + new.2 - old.2);
                }
                // (kept where the picture is: a finger pushing past an edge is not remembered)
                let at = self.rect(r, size);
                self.pan = (at.x - (r.x + (r.w - at.w) / 2), at.y - (r.y + (r.h - at.h) / 2));
            }
            (Phase::Up, Some(i)) => {
                self.fingers[i] = None;
                let tapped = (x - self.down.0).abs() < SLOP && (y - self.down.1).abs() < SLOP && self.fingers[1 - i].is_none();
                if tapped {
                    match self.tap.take() {
                        Some((t, tx, ty)) if now.saturating_sub(t) <= DOUBLE_TAP_TICKS && (x - tx).abs() < 3 * SLOP && (y - ty).abs() < 3 * SLOP => {
                            self.scale = if self.zoomed() { 1000 } else { 2500 };
                            self.pan = if self.zoomed() { ((r.x + r.w / 2 - x) * 3 / 2, (r.y + r.h / 2 - y) * 3 / 2) } else { (0, 0) };
                        }
                        _ => self.tap = Some((now, x, y)),
                    }
                }
            }
            (Phase::Cancel, Some(i)) => self.fingers[i] = None,
            _ => {}
        }
        *self != before
    }
}

impl Frame {
    /// The actions of a row swiped open (`offset` pixels so far), at its right: grey squares with symbols. Draw the row itself shifted left by `offset`
    /// first, clipped to its place.
    pub fn row_actions(&mut self, r: Rect, actions: &[Icon], offset: i32, pressed: Option<usize>) {
        // (a row that swipes keeps its sideways drags, open or shut)
        self.sideways(r, false);
        if offset <= 0 {
            return;
        }
        let shown = Rect::new(r.x + r.w - offset, r.y, offset, r.h);
        let _ = self.list.push_clip(shown);
        let full = r.h * actions.len() as i32;
        for (i, &icon) in actions.iter().enumerate() {
            let a = action_rect(r, actions.len(), i);
            self.icon_button(Rect::new(a.x + full - offset + 2, a.y, a.w - 2, a.h), icon, pressed == Some(i));
        }
        let _ = self.list.pop_clip();
    }

    /// The handle a row is dragged by ([`handle_rect`]), lit while it is held.
    pub fn drag_handle(&mut self, r: Rect, held: bool) {
        let h = handle_rect(r);
        let side = h.w / 3;
        self.icon(Rect::new(h.x + (h.w - side) / 2, h.y + (h.h - side) / 2, side, side), Icon::Drag, if held { Ink::Primary } else { Ink::Dim });
    }

    /// A strip in `r` whose content, `content_w` wide, scrolls sideways: `draw` draws it with its left edge at the `x` it is given.
    pub fn strip(&mut self, r: Rect, s: &mut HScroll, content_w: i32, draw: impl FnOnce(&mut Frame, i32)) {
        self.sideways(r, true);
        s.0.set_bounds(r.w, content_w);
        s.0.update(self.now);
        let _ = self.list.push_clip(r);
        let was = self.visible;
        self.visible = Some(was.map_or(r, |v| v.intersect(&r)));
        draw(self, r.x - s.offset());
        self.visible = was;
        let _ = self.list.pop_clip();
    }

    /// The picture `image` of `size` in `r`, zoomed and moved as `zoom` has it.
    pub fn zoomed_picture(&mut self, r: Rect, image: ImageId, size: (i32, i32), zoom: &Zoom) {
        // (zoomed in, one finger moves it about)
        if zoom.zoomed() {
            self.sideways(r, false);
        }
        let _ = self.list.push_clip(r);
        let _ = self.list.blit_scaled(image, zoom.rect(r, size), 0, 255);
        let _ = self.list.pop_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_slides_open_and_shut() {
        let mut s = SwipeRow::default();
        s.open(2, 100);
        assert!(s.animating(105) && !s.animating(100 + SLIDE_TICKS));
        assert_eq!(s.offset(2, 100, 2, 100 + SLIDE_TICKS), 200);
        assert_eq!(s.offset(1, 100, 2, 100 + SLIDE_TICKS), 0);
        s.open(3, 200);
        assert_eq!(s.offset(2, 100, 2, 200 + SLIDE_TICKS), 0, "only one at a time");
        s.close(300);
        assert_eq!(s.offset(3, 100, 2, 300), 200);
        assert_eq!(s.offset(3, 100, 2, 300 + SLIDE_TICKS), 0);
        let r = Rect::new(0, 0, 500, 100);
        assert_eq!(action_at(r, 2, 450, 50), Some(1));
        assert_eq!(action_at(r, 2, 350, 50), Some(0));
        assert_eq!(action_at(r, 2, 250, 50), None);
    }

    #[test]
    fn a_dragged_row_takes_a_new_place_and_the_others_make_room() {
        let mut d = Reorder::default();
        d.down(1, 150);
        d.moved(150 + 210);
        assert_eq!((d.offset(1, 100, 5), d.offset(2, 100, 5), d.offset(3, 100, 5), d.offset(4, 100, 5)), (210, -100, -100, 0));
        let moved = d.up(100, 5).unwrap();
        assert_eq!(moved, (1, 3));
        let mut v = alloc::vec!['a', 'b', 'c', 'd', 'e'];
        reorder(&mut v, moved.0, moved.1);
        assert_eq!(v, ['a', 'c', 'd', 'b', 'e']);
        d.down(0, 0);
        d.moved(-500);
        assert_eq!(d.offset(0, 100, 5), 0, "not above the first");
        assert_eq!(d.up(100, 5), None);
    }

    #[test]
    fn a_grid_places_its_cells_and_finds_them_again() {
        let g = Grid::new(10, 20, 320, 3, 10, 0);
        assert_eq!(g.cell(4), Rect::new(120, 130, 100, 100));
        assert_eq!(g.at(7, 125, 135), Some(4));
        assert_eq!(g.at(4, 125, 135), None);
        assert_eq!(g.height(7), 320);
    }

    #[test]
    fn a_drag_is_either_sideways_or_a_scroll() {
        let mut a = DragAxis::default();
        a.down(100, 100);
        assert_eq!(a.moved(105, 110), None);
        assert_eq!(a.moved(160, 130), Some(Axis::Across));
        assert_eq!(a.moved(160, 900), Some(Axis::Across), "decided once");
    }

    #[test]
    fn two_fingers_zoom_a_picture_and_two_taps_too() {
        let r = Rect::new(0, 0, 400, 400);
        let mut z = Zoom::default();
        assert_eq!(z.rect(r, (200, 100)), Rect::new(0, 100, 400, 200));
        z.pointer(r, (200, 100), 1, Phase::Down, 150, 200, 0);
        z.pointer(r, (200, 100), 2, Phase::Down, 250, 200, 0);
        z.pointer(r, (200, 100), 2, Phase::Move, 350, 200, 1);
        assert_eq!(z.scale, 2000);
        let big = z.rect(r, (200, 100));
        assert_eq!((big.w, big.h), (800, 400));
        z.pointer(r, (200, 100), 1, Phase::Up, 150, 200, 2);
        z.pointer(r, (200, 100), 2, Phase::Move, 2000, 200, 3);
        assert_eq!(z.rect(r, (200, 100)).x, 0, "never further than covers the place");
        z.pointer(r, (200, 100), 2, Phase::Up, 2000, 200, 4);
        for t in [100, 110] {
            z.pointer(r, (200, 100), 3, Phase::Down, 200, 200, t);
            z.pointer(r, (200, 100), 3, Phase::Up, 200, 200, t + 2);
        }
        assert!(!z.zoomed());
    }
}
