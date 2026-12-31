//! The system's bars, as SystemUI draws them over the apps and the lock screen draws them for itself (before anybody is logged in no SystemUI runs): the status
//! bar's network, battery and clock, and the navigation bar's arrowhead that puts the keyboard away.
use crate::proto::Battery;
use crate::ui::{self, Icon, Ink};
use alloc::format;
use metallium_draw::{CommandList, FaceId, Rect};

const BG: u32 = 0x000000;
const INK: u32 = 0xFFFFFF;

/// The status bar's height on a screen `h` high.
pub fn status_h(h: i32) -> i32 {
    (h / 28).max(40)
}

/// The navigation bar's (Android's 48 dp, about an eighteenth of a phone's screen).
pub fn nav_h(h: i32) -> i32 {
    (h / 18).max(48)
}

/// A line `w` wide through `pts`, with round ends and round joints (all in 16ths of a pixel).
fn path(l: &mut CommandList, pts: &[(i32, i32)], w: i32, color: u32) {
    for p in pts.windows(2) {
        let _ = l.line(p[0], p[1], w, color, 255);
    }
    for &p in pts {
        let _ = l.disc(p, w / 2, color, 255);
    }
}

fn text(l: &mut CommandList, x: i32, y: i32, face: FaceId, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(x - b.x, y - b.y, face, INK, 255, s);
}

/// The battery, its right end at `right`, `h` high from `y`: an outline with its cap, filled to the level (green while charging, red when low), and to its left a
/// bolt while charging and the percentage in `face`. Without a battery (or before it is known) the outline alone.
pub fn battery(l: &mut CommandList, right: i32, y: i32, h: i32, face: FaceId, b: Option<Battery>) {
    // (drawn in 16ths of a pixel, the pole at the right)
    let w = h * 2;
    let lw = (h / 8).max(2);
    let x = right - w - 1 - lw * 2;
    let (x0, y0, x1, y1) = (x * 16 + lw * 8, y * 16 + lw * 8, (x + w) * 16 - lw * 8, (y + h) * 16 - lw * 8);
    path(l, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], lw * 16, INK);
    let _ = l.fill_round(Rect::new(x + w + 1, y + h / 3, lw * 2, h - 2 * (h / 3)), lw, INK, 255);
    let Some(b) = b else { return };
    let fill = if b.charging || b.full { 0x5CC46B } else if b.percent <= 15 { 0xE5484D } else { INK };
    let inner = w - 4 * lw;
    let _ = l.fill(Rect::new(x + 2 * lw, y + 2 * lw, inner * b.percent as i32 / 100, h - 4 * lw), fill);
    let mut left = x - h / 3;
    if b.charging {
        let (bx, q) = (left - h / 2, h / 8);
        ui::polygon(l, &[(bx + 3 * q, y), (bx, y + h / 2 + q), (bx + 2 * q, y + h / 2 + q), (bx + q, y + h), (bx + 4 * q, y + h / 2 - q), (bx + 2 * q, y + h / 2 - q)], fill, 255);
        left = bx - h / 4;
    }
    let pct = format!("{}%", b.percent);
    let pb = ui::bounds(face, &pct);
    text(l, left - pb.w, y + (h - pb.h) / 2, face, &pct);
}

/// The status bar across the top of `f`, `w` x `h`, black: the network at the left (the signal's bars, dim: the phone has no SIM; the Wi-Fi's arcs while `wifi` is on), the battery and
/// the time (hours, minutes; none: no clock) at the right.
pub fn status(f: &mut ui::Frame, w: i32, h: i32, wifi: bool, time: Option<(i64, i64)>, power: Option<Battery>) {
    let _ = f.list().fill(Rect::new(0, 0, w, h), BG);
    let m = w / 24;
    let gh = ui::bounds(FaceId::Body, "00:00").h;
    let bw = (gh / 5).max(3);
    if wifi {
        // (the toolkit's symbol, as the quick action and Settings show it, after the signal's bars)
        let side = gh * 13 / 10;
        f.icon(Rect::new(m + 4 * (bw + bw / 2 + 1) + m / 2, (h - side) / 2 - gh / 10, side, side), Icon::Wifi(0), Ink::Primary);
    }
    let l = f.list();
    let mut right = w - m;
    if let Some((hh, mm)) = time {
        let clock = format!("{hh:02}:{mm:02}");
        let b = ui::bounds(FaceId::Body, &clock);
        text(l, right - b.w, (h - b.h) / 2, FaceId::Body, &clock);
        right -= b.w + m / 2;
    }
    let bh = gh * 4 / 5;
    battery(l, right, (h - bh) / 2, bh, FaceId::Caption, power);
    // the signal: four bars rising, grey (no service)
    let base = (h + gh) / 2;
    for k in 0..4 {
        let kh = gh * (k + 1) / 4;
        let _ = l.fill_round(Rect::new(m + k * (bw + bw / 2 + 1), base - kh, bw, kh), bw / 2, 0x5A5A5A, 255);
    }
}

/// The arrowhead pointing down that puts the keyboard away, in the middle of the navigation bar's first third (`w` x `h`, its top at `y`), in `color`.
pub fn keyboard_down(l: &mut CommandList, w: i32, y: i32, h: i32, color: u32) {
    let s = (h * 22 / 100).max(10) * 16;
    let lw = (h / 26).max(3) * 16;
    let (cx, cy) = (w / 6 * 16, (y + h / 2) * 16);
    let at = |x: i32, y: i32| (cx + s * x / 100, cy + s * y / 100);
    path(l, &[at(-100, -50), at(0, 50), at(100, -50)], lw, color);
}
