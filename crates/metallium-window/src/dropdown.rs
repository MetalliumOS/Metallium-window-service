//! A dropdown's list: it drops down from the box it belongs to, over the page, which stays as it is. An app asks for it with [`crate::pick::Pick::List`]
//! ([`crate::os::app::AppWindow::pick`]) after a tap on a [`crate::ui::Frame::dropdown`], and hears the choice (`View::picked`); a tap elsewhere shuts it.
//!
//! The chosen item is written in Magic (the wallpaper in its letters); the one a finger is on lies on a lighter grey.
use crate::scroll::{Scroll, Touch};
use crate::ui::{self, Frame, Theme};
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};
use metallium_window_proto::Phase;

/// How high an item is, and the room above the first and below the last.
const ITEM: i32 = 110;
const PAD: i32 = 8;

/// The box with the value in a dropdown's row `r` (as the toolkit draws it).
pub fn value_box(r: Rect) -> Rect {
    let pad = (r.h / 5).max(12);
    let (w, h) = (r.w * 11 / 20, r.h * 3 / 4);
    Rect::new(r.x + r.w - pad - w, r.y + (r.h - h) / 2, w, h)
}

/// What a touch did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Nothing,
    Changed,
    Chosen(usize),
}

/// A dropdown that is open.
pub struct Dropdown {
    pub tag: u32,
    items: Vec<String>,
    chosen: usize,
    /// Where it lies when all of it shows, on the window.
    pub rect: Rect,
    /// It opens upward (there was no room under the box).
    pub up: bool,
    scroll: Scroll,
    /// The item a finger is on.
    pressed: Option<usize>,
}

impl Dropdown {
    /// One under `anchor` (the box with the value), or over it where there is more room, on a window of `size` whose bars take `insets` (top, bottom).
    pub fn new(tag: u32, items: Vec<String>, chosen: usize, anchor: Rect, size: (i32, i32), insets: (i32, i32)) -> Dropdown {
        let want = items.len() as i32 * ITEM + 2 * PAD;
        let (below, above) = (size.1 - insets.1 - anchor.y - anchor.h - PAD, anchor.y - insets.0 - PAD);
        let up = below < want && above > below;
        let h = want.min(if up { above } else { below }).max(ITEM);
        let m = (size.0 / 24).max(16);
        let w = anchor.w.max(size.0 * 2 / 5).min(size.0 - 2 * m);
        let x = (anchor.x + anchor.w - w).clamp(m, (size.0 - m - w).max(m));
        let rect = Rect::new(x, if up { anchor.y - h } else { anchor.y + anchor.h }, w, h);
        let mut scroll = Scroll::new();
        scroll.set_bounds(h - 2 * PAD, items.len() as i32 * ITEM);
        scroll.reveal(chosen as i32 * ITEM, ITEM);
        Dropdown { tag, items, chosen, rect, up, scroll, pressed: None }
    }

    /// Where its items scroll, in its own coordinates.
    fn area(&self) -> Rect {
        Rect::new(0, PAD, self.rect.w, self.rect.h - 2 * PAD)
    }

    /// Whether its items are still moving (draw again next tick).
    pub fn animating(&self, now: u64) -> bool {
        self.scroll.moving(now)
    }

    /// Its picture (its own coordinates), at tick `now`.
    pub fn list(&mut self, theme: &Theme, now: u64) -> CommandList {
        self.scroll.update(now);
        let (area, off) = (self.area(), self.scroll.offset());
        let mut f = Frame::new((self.rect.w as u32, self.rect.h as u32), (0, 0), *theme);
        let _ = f.list().fill(Rect::new(0, 0, self.rect.w, self.rect.h), ui::MENU);
        let _ = f.list().push_clip(area);
        let line = ui::measure(FaceId::Title, "Ag").1;
        for (i, item) in self.items.iter().enumerate() {
            let r = Rect::new(0, area.y + i as i32 * ITEM - off, self.rect.w, ITEM);
            if r.y + r.h <= area.y || r.y >= area.y + area.h {
                continue;
            }
            if self.pressed == Some(i) {
                let _ = f.list().fill(r, ui::PRESSED);
            }
            let ink = if i == self.chosen { Theme::MAGIC_INK } else { theme.effective().ink };
            let _ = f.list().label(24, r.y + (ITEM - line) / 2, FaceId::Title, ink, 255, item);
        }
        let _ = f.list().pop_clip();
        f.into_list()
    }

    /// A finger on it (its own coordinates).
    pub fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32, now: u64) -> Outcome {
        let area = self.area();
        let item = |content_y: i32, n: usize| usize::try_from(content_y.div_euclid(ITEM)).ok().filter(|&i| i < n);
        if phase == Phase::Down {
            self.pressed = item(y - area.y + self.scroll.offset(), self.items.len());
        }
        match self.scroll.pointer(area, id, phase, x, y, now) {
            Touch::Tap(_, y) => {
                self.pressed = None;
                item(y, self.items.len()).map_or(Outcome::Changed, Outcome::Chosen)
            }
            Touch::None => Outcome::Changed,
            _ => {
                self.pressed = None;
                Outcome::Changed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fruit(n: usize) -> Vec<String> {
        (0..n).map(|i| alloc::format!("{i}")).collect()
    }

    #[test]
    fn it_drops_under_its_box_or_rises_over_it_and_a_tap_chooses() {
        let (size, insets) = ((1080, 2340), (80, 120));
        let row = Rect::new(40, 600, 1000, 140);
        let anchor = value_box(row);
        let mut d = Dropdown::new(1, fruit(4), 1, anchor, size, insets);
        assert!(!d.up && d.rect.y == anchor.y + anchor.h && d.rect.h == 4 * ITEM + 2 * PAD);
        d.pointer(0, Phase::Down, 100, PAD + 2 * ITEM + 10, 0);
        assert_eq!(d.pointer(0, Phase::Up, 100, PAD + 2 * ITEM + 10, 2), Outcome::Chosen(2));
        // (low on the screen it opens upward, and a long one stays on the screen)
        let low = Dropdown::new(1, fruit(4), 0, Rect::new(400, 2100, 500, 100), size, insets);
        assert!(low.up && low.rect.y + low.rect.h == 2100);
        let long = Dropdown::new(1, fruit(60), 50, anchor, size, insets);
        assert!(long.rect.y + long.rect.h <= size.1 - insets.1);
        assert!(long.scroll.offset() > 0, "the chosen one is in sight");
    }
}
