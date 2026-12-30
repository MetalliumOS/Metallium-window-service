//! An app's own icon, shown on its Start tile and in the app list in place of the name's first letter: a small text file, `res/icon` in the app's package.
//!
//! One shape a line, on a 48 by 48 grid (whole numbers), drawn in the order written; `#` starts a comment.
//!
//! ```text
//! color RRGGBB                  # the shapes after it (none yet: the tile's ink, white); `color ink` goes back
//! rect x y width height [radius]
//! circle cx cy r
//! ring cx cy r thickness        # r is the outer radius
//! line x0 y0 x1 y1 thickness    # with round ends
//! poly x0 y0 x1 y1 x2 y2 ...    # a filled outline, up to 24 corners
//! ```
//!
//! At most [`MAX_BYTES`] bytes and [`MAX_SHAPES`] shapes. A file with anything else in it is not an icon (the letter is shown).

use alloc::vec::Vec;
use metallium_draw::{CommandList, Rect};

/// The grid's size.
pub const GRID: i32 = 48;
/// The largest icon file.
pub const MAX_BYTES: usize = 1024;
/// The most shapes in one.
pub const MAX_SHAPES: usize = 32;
const MAX_CORNERS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    Rect(i32, i32, i32, i32, i32),
    Circle(i32, i32, i32),
    Ring(i32, i32, i32, i32),
    Line(i32, i32, i32, i32, i32),
    Poly(Vec<(i32, i32)>),
}

/// An icon that was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIcon {
    shapes: Vec<(Option<u32>, Shape)>,
}

/// A circle every 11.25 degrees, from the right going down (thousandths).
const CIRCLE: [(i32, i32); 32] = [(1000, 0), (981, 195), (924, 383), (831, 556), (707, 707), (556, 831), (383, 924), (195, 981), (0, 1000), (-195, 981), (-383, 924), (-556, 831), (-707, 707), (-831, 556), (-924, 383), (-981, 195), (-1000, 0), (-981, -195), (-924, -383), (-831, -556), (-707, -707), (-556, -831), (-383, -924), (-195, -981), (0, -1000), (195, -981), (383, -924), (556, -831), (707, -707), (831, -556), (924, -383), (981, -195)];

impl AppIcon {
    pub fn parse(text: &str) -> Option<AppIcon> {
        if text.len() > MAX_BYTES {
            return None;
        }
        let mut shapes = Vec::new();
        let mut color = None;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let mut words = line.split_ascii_whitespace();
            let Some(kind) = words.next() else { continue };
            if kind == "color" {
                let c = words.next()?;
                color = if c == "ink" { None } else { Some(u32::from_str_radix(c, 16).ok().filter(|_| c.len() == 6)?) };
                if words.next().is_some() {
                    return None;
                }
                continue;
            }
            let mut n = Vec::new();
            for w in words {
                let v: i32 = w.parse().ok()?;
                if !(-GRID..=2 * GRID).contains(&v) || n.len() >= 2 * MAX_CORNERS {
                    return None;
                }
                n.push(v);
            }
            let shape = match (kind, n.as_slice()) {
                ("rect", &[x, y, w, h]) => Shape::Rect(x, y, w, h, 0),
                ("rect", &[x, y, w, h, r]) => Shape::Rect(x, y, w, h, r.max(0)),
                ("circle", &[x, y, r]) if r > 0 => Shape::Circle(x, y, r),
                ("ring", &[x, y, r, t]) if r > 0 && t > 0 => Shape::Ring(x, y, r, t.min(r)),
                ("line", &[x0, y0, x1, y1, t]) if t > 0 => Shape::Line(x0, y0, x1, y1, t),
                ("poly", p) if p.len() >= 6 && p.len() % 2 == 0 => Shape::Poly(p.chunks(2).map(|c| (c[0], c[1])).collect()),
                _ => return None,
            };
            if shapes.len() >= MAX_SHAPES {
                return None;
            }
            shapes.push((color, shape));
        }
        (!shapes.is_empty()).then_some(AppIcon { shapes })
    }

    /// Draw into the middle square of `r`; `ink` is the colour of the shapes that name none.
    pub fn draw(&self, l: &mut CommandList, r: Rect, ink: u32) {
        let side = r.w.min(r.h);
        if side <= 0 {
            return;
        }
        // (sixteenths of a pixel)
        let (x0, y0) = ((r.x + (r.w - side) / 2) * 16, (r.y + (r.h - side) / 2) * 16);
        let len = |v: i32| v * side * 16 / GRID;
        let at = |x: i32, y: i32| (x0 + len(x), y0 + len(y));
        for (color, shape) in &self.shapes {
            let c = color.unwrap_or(ink);
            match shape {
                Shape::Rect(x, y, w, h, radius) => {
                    let (a, b) = (at(*x, *y), at(x + w, y + h));
                    let _ = l.fill_round(Rect::new(a.0 / 16, a.1 / 16, (b.0 - a.0) / 16, (b.1 - a.1) / 16), len(*radius) / 16, c, 255);
                }
                Shape::Circle(x, y, rr) => {
                    let _ = l.disc(at(*x, *y), len(*rr), c, 255);
                }
                Shape::Ring(x, y, rr, t) => {
                    // (the outer circle one way and the inner one back)
                    let o = at(*x, *y);
                    let point = |k: usize, radius: i32| (o.0 + CIRCLE[k % 32].0 * radius / 1000, o.1 + CIRCLE[k % 32].1 * radius / 1000);
                    let mut p: Vec<(i32, i32)> = (0..=32).map(|k| point(k, len(*rr))).collect();
                    p.extend((0..=32).rev().map(|k| point(k, len(rr - t))));
                    let _ = l.poly(&p, c, 255);
                }
                Shape::Line(ax, ay, bx, by, t) => {
                    let (a, b) = (at(*ax, *ay), at(*bx, *by));
                    let _ = l.line(a, b, len(*t), c, 255);
                    let _ = l.disc(a, len(*t) / 2, c, 255);
                    let _ = l.disc(b, len(*t) / 2, c, 255);
                }
                Shape::Poly(p) => {
                    let pts: Vec<(i32, i32)> = p.iter().map(|&(x, y)| at(x, y)).collect();
                    let _ = l.poly(&pts, c, 255);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_read_and_anything_else_is_refused() {
        let i = AppIcon::parse("# a clock\nring 24 24 20 4\ncolor E5484D\nline 24 24 24 12 4 # hand\ncolor ink\npoly 1 1 5 1 5 5\n").unwrap();
        assert_eq!(i.shapes.len(), 3);
        assert_eq!(i.shapes[1].0, Some(0xE5484D));
        assert_eq!(i.shapes[2].0, None);
        for bad in ["", "star 1 2 3", "circle 1 2", "poly 1 2 3 4", "circle 1 1 5000", "color red\ncircle 1 1 1"] {
            assert!(AppIcon::parse(bad).is_none(), "{bad}");
        }
        assert!(AppIcon::parse(&"circle 1 1 1\n".repeat(MAX_SHAPES + 1)).is_none());
        let mut l = CommandList::new();
        i.draw(&mut l, Rect::new(0, 0, 96, 96), 0xFFFFFF);
    }
}
