//! The windows behind a page's parts that scroll ([`crate::ui::Frame::scrolled`]): each holds one piece of the content, drawn once and then only moved; a window
//! whose piece scrolled away is used again for one that comes. **An app does nothing for this**: it draws its page, and the app window places the pieces.
//!
//! The one rule, kept by [`place`] and checked by its tests after every single request, since the window service may show the screen between any two of them:
//! **a window that can be seen shows its own piece at that piece's place.** So a window used again is hidden before it is drawn over, and what only moves
//! goes all at once before anything else is drawn. (Breaking it showed as other parts of a page flickering up while it scrolled, 2027-01-02.)
use crate::ui::{self, Scrolled};
use alloc::vec::Vec;
use metallium_draw::{CommandList, Rect};

/// Where a piece's picture is: its top left in the app window's coordinates, and its size.
pub(crate) type Layer = (i32, i32, u32, u32);

/// A piece's window.
pub(crate) struct Part<W> {
    pub(crate) win: W,
    /// Which piece of which part it shows (`ui::Scrolled::key`).
    pub(crate) key: u32,
    /// The picture it was last given.
    sent: Vec<u8>,
    /// All zero: not placed.
    pub(crate) layer: Layer,
    at: Rect,
}

/// What [`place`] asks of the window service.
pub(crate) trait Stage<W> {
    /// Keep the screen as it is until the caller lets go; whether it is kept.
    fn hold(&mut self) -> bool;
    fn create(&mut self, size: (u32, u32)) -> Option<W>;
    fn destroy(&mut self, w: W);
    fn draw(&mut self, w: W, list: &CommandList);
    fn set_layer(&mut self, w: W, layer: Layer);
    fn move_layers(&mut self, moves: &[(W, Layer)]);
    /// Where the window can be seen (nothing: it cannot).
    fn set_rect(&mut self, w: W, r: Rect);
}

/// Give the pieces drawn this time (`parts`) their windows, `old` being last time's. `sw` is the app window's width. Returns the windows as they are now, and
/// whether the screen was held.
pub(crate) fn place<W: Copy>(stage: &mut dyn Stage<W>, old: Vec<Part<W>>, sw: u32, parts: Vec<Scrolled>) -> (Vec<Part<W>>, bool) {
    // (windows whose piece is gone: given to the new pieces, the rest closed)
    let (mut kept, mut free): (Vec<Part<W>>, Vec<Part<W>>) = old.into_iter().partition(|p| parts.iter().any(|q| q.key == p.key));
    // (anything to be seen changing: none of it is to be seen arriving one by one)
    let encoded: Vec<Vec<u8>> = parts.iter().map(|p| metallium_draw::wire::encode(&p.list).unwrap_or_default()).collect();
    let changed = parts.iter().zip(&encoded).any(|(p, b)| kept.iter().find(|k| k.key == p.key).is_none_or(|k| k.sent != *b || k.at != p.at));
    let held = changed && stage.hold();
    let mut placed = Vec::new();
    for (p, bytes) in parts.into_iter().zip(encoded) {
        let i = match kept.iter().position(|k| k.key == p.key) {
            Some(i) => i,
            None => {
                let part = match free.pop() {
                    // (hidden before anything else: it is drawn over, and must not show that where it was)
                    Some(f) => {
                        stage.set_rect(f.win, Rect::default());
                        Part { win: f.win, key: p.key, sent: Vec::new(), layer: (0, 0, 0, 0), at: Rect::default() }
                    }
                    None => {
                        let Some(win) = stage.create((sw, ui::PIECE as u32)) else { continue };
                        Part { win, key: p.key, sent: Vec::new(), layer: (0, 0, 0, 0), at: Rect::default() }
                    }
                };
                kept.push(part);
                kept.len() - 1
            }
        };
        placed.push((i, p, bytes));
    }
    for f in free {
        stage.destroy(f.win);
    }
    // the pieces that only move, all at once, first: what shows is one place of the content throughout
    let layer_of = |p: &Scrolled| (p.left, p.top, sw, ui::PIECE as u32);
    let mut moves = Vec::new();
    for (i, p, _) in &placed {
        let part = &mut kept[*i];
        if part.layer.2 != 0 && layer_of(p) != part.layer {
            part.layer = layer_of(p);
            moves.push((part.win, part.layer));
        }
    }
    if !moves.is_empty() {
        stage.move_layers(&moves);
    }
    // then what has something new to show: drawn, and (a piece that was not placed) placed once it is drawn
    for (i, p, bytes) in placed {
        let part = &mut kept[i];
        if bytes != part.sent {
            stage.draw(part.win, &p.list);
            part.sent = bytes;
        }
        if part.layer.2 == 0 {
            part.layer = layer_of(&p);
            stage.set_layer(part.win, part.layer);
        }
        if p.at != part.at {
            stage.set_rect(part.win, p.at);
            part.at = p.at;
        }
    }
    (kept, held)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Rect = Rect { x: 0, y: 200, w: 1080, h: 1600 };

    #[derive(Clone, Default)]
    struct Shown {
        /// The piece drawn in it (the test writes it as the fill's colour).
        piece: Option<u32>,
        layer: Layer,
        at: Rect,
    }

    /// A screen that checks the rule after every request.
    struct Fake {
        windows: Vec<Option<Shown>>,
        /// How far the content was scrolled last time and this time.
        off: (i32, i32),
        requests: usize,
    }

    impl Fake {
        fn check(&mut self, after: &str) {
            self.requests += 1;
            for w in self.windows.iter().flatten() {
                let on_screen = w.layer.2 != 0 && !Rect::new(0, w.layer.1, 1080, ui::PIECE).intersect(&w.at).is_empty();
                if !on_screen {
                    continue;
                }
                let piece = w.piece.unwrap_or_else(|| panic!("a window with nothing drawn in it shows, after {after}"));
                let place = |off: i32| AT.y + piece as i32 * ui::PIECE - off;
                assert!(w.layer.1 == place(self.off.0) || w.layer.1 == place(self.off.1), "piece {piece} shows at {} after {after} (offset {:?})", w.layer.1, self.off);
            }
        }
        fn window(&mut self, w: usize) -> &mut Shown {
            self.windows[w].as_mut().expect("a request for a window that is gone")
        }
    }

    impl Stage<usize> for Fake {
        fn hold(&mut self) -> bool {
            // (the rule is to hold without it: a hold runs out)
            false
        }
        fn create(&mut self, _size: (u32, u32)) -> Option<usize> {
            self.windows.push(Some(Shown::default()));
            Some(self.windows.len() - 1)
        }
        fn destroy(&mut self, w: usize) {
            self.windows[w] = None;
            self.check("destroy");
        }
        fn draw(&mut self, w: usize, list: &CommandList) {
            let metallium_draw::Cmd::Fill { color, .. } = list.commands()[0] else { panic!() };
            self.window(w).piece = Some(color);
            self.check("draw");
        }
        fn set_layer(&mut self, w: usize, layer: Layer) {
            self.window(w).layer = layer;
            self.check("set_layer");
        }
        fn move_layers(&mut self, moves: &[(usize, Layer)]) {
            for &(w, layer) in moves {
                self.window(w).layer = layer;
            }
            self.check("move_layers");
        }
        fn set_rect(&mut self, w: usize, r: Rect) {
            self.window(w).at = r;
            self.check("set_rect");
        }
    }

    /// The pieces of a page scrolled to `off`, as `Frame::scrolled` makes them.
    fn pieces(off: i32, height: i32) -> Vec<Scrolled> {
        let last = (height - 1) / ui::PIECE;
        let (first, end) = ((off / ui::PIECE - 2).max(0), ((off + AT.h - 1) / ui::PIECE + 2).min(last));
        (first..=end)
            .map(|k| {
                let mut list = CommandList::new();
                let _ = list.fill(Rect::new(0, 0, 1080, ui::PIECE), k as u32);
                Scrolled { at: AT, top: AT.y + k * ui::PIECE - off, left: 0, key: k as u32, list, holes: Vec::new(), paged: false }
            })
            .collect()
    }

    #[test]
    fn nothing_ever_shows_at_anothers_place_while_a_page_scrolls() {
        let height = 12_000;
        let mut screen = Fake { windows: Vec::new(), off: (0, 0), requests: 0 };
        let mut windows = Vec::new();
        // slowly, by flicks that jump several pieces a frame, back again, and to both ends
        let mut at = 0;
        for step in [0, 10, 300, 600, 1500, 2600, 40, 3000, 3000, -1200, -5000, 9000, -9000, 7, 10_400, -10_400, 512, 512, 512] {
            let to = (at + step).clamp(0, height - AT.h);
            screen.off = (at, to);
            windows = place(&mut screen, windows, 1080, pieces(to, height)).0;
            at = to;
            // (and once done, every piece is at its place of now)
            screen.off = (to, to);
            screen.check("the whole frame");
        }
        assert!(screen.requests > 100);
        assert!(screen.windows.iter().flatten().count() <= 9, "windows are used again, not made for every piece");
    }
}
