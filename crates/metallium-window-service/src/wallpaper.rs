//! The wallpaper: no picture from a file, but two colours (the look's) in soft, out-of-focus pools that drift slowly round each other. The window service
//! paints it small (a twentieth of the screen each way: it is soft all over) into a picture of the GPU's, which scales it up smoothly, and puts it under
//! wherever a window paints Magic (blits `MAGIC_IMAGE`: its picture is left open there), the wallpaper windows among them, and into the cards of recents.

use crate::scene::{Entry, SceneGpu};
use crate::{Pages, WindowService};
use alloc::vec::Vec;
use metallium_gfx::Rect;
use metallium_window_proto::Theme;

/// How many screen pixels a pixel of the picture stands for, each way.
pub(crate) const SCALE: i32 = 20;
/// How often the pools move, in milliseconds.
pub(crate) const STEP_MS: u64 = 66;

/// Each pool: which colour (0 or 1), where it drifts round (thousandths of the screen), how far it goes, how long a round takes (ms, across and down),
/// and how far it reaches (thousandths of the screen's width).
const POOLS: [(usize, (i32, i32), (i32, i32), (u64, u64), i32); 6] = [
    (0, (220, 140), (260, 120), (41_000, 53_000), 850),
    (1, (820, 260), (230, 160), (47_000, 37_000), 700),
    (1, (180, 560), (300, 140), (59_000, 43_000), 750),
    (0, (760, 640), (260, 180), (39_000, 61_000), 900),
    (0, (300, 900), (280, 110), (51_000, 45_000), 650),
    (1, (740, 920), (240, 120), (44_000, 57_000), 800),
];

/// A smooth swing between -1000 and 1000 that takes `period` for a round (two half parabolas).
fn swing(clock: u64, period: u64) -> i32 {
    let p = (clock % period * 2000 / period) as i32;
    let (half, sign) = if p < 1000 { (p, 1) } else { (p - 1000, -1) };
    sign * (half * (1000 - half) / 250)
}

/// The wallpaper at `clock`, `w` x `h` pixels (opaque `0xFFRRGGBB`), in the colours `a` and `b`, run into each other as far as `smooth` (0 to 100) says.
pub fn gradient(w: i32, h: i32, a: u32, b: u32, smooth: u8, clock: u64) -> Vec<u32> {
    let (w, h) = (w.max(1), h.max(1));
    // (everything in thousandths of the width, so that the pools are round)
    let tall = 1000 * h / w;
    let pools: Vec<(usize, i32, i32, i64)> = POOLS
        .iter()
        .enumerate()
        .map(|(k, &(colour, (x, y), (dx, dy), (tx, ty), reach))| {
            let x = x + swing(clock + k as u64 * 7_000, tx) * dx / 1000;
            let y = (y + swing(clock + k as u64 * 11_000 + ty / 4, ty) * dy / 1000) * tall / 1000;
            (colour, x, y, (reach as i64 * reach as i64))
        })
        .collect();
    // (how far the two are drawn apart, in 256ths: 4 times at 0, one and a half in the middle, and at 100 less than they mix by themselves)
    let s = smooth.min(100) as i32;
    let apart = if s <= 50 { 1024 - (1024 - 384) * s / 50 } else { 384 - (384 - 128) * (s - 50) / 50 };
    let mut out = Vec::with_capacity((w * h) as usize);
    for py in 0..h {
        let y = (2 * py + 1) * tall / (2 * h);
        for px in 0..w {
            let x = (2 * px + 1) * 500 / w;
            // (a little of both everywhere: between the first at the top and the second at the bottom)
            let down = (y * 120 / tall.max(1)) as i64;
            let mut weight = [180 - down, 60 + down];
            for &(colour, cx, cy, r2) in &pools {
                let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
                let d2 = dx * dx + dy * dy;
                if d2 < r2 {
                    let near = 1000 - d2 * 1000 / r2;
                    weight[colour] += near * near / 1000;
                }
            }
            let t = weight[1] * 1024 / (weight[0] + weight[1]).max(1);
            // (drawn apart: more of each colour by itself, less of the mud between)
            let t = ((t - 512) * apart as i64 / 256 + 512).clamp(0, 1024);
            let mix = |s: u32| (((a >> s & 255) as i64 * (1024 - t) + (b >> s & 255) as i64 * t + 512) >> 10) as u32;
            out.push(0xFF00_0000 | mix(16) << 16 | mix(8) << 8 | mix(0));
        }
    }
    out
}

impl<P: Pages> WindowService<P> {
    /// The wallpaper's picture (made the first time, painted again when it has moved or its colours changed): its number and size.
    pub(crate) fn wallpaper_pic(&mut self, gpu: &mut dyn SceneGpu) -> Option<(u8, i32, i32)> {
        let (w, h) = ((self.screen.0 / SCALE).max(8), (self.screen.1 / SCALE).max(8));
        let id = match self.wall_pic {
            Some((id, _)) => id,
            None => {
                let id = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, w, h))? as u8;
                self.scene_ids[id as usize] = true;
                id
            }
        };
        let now = (self.theme.color_a, self.theme.color_b, self.theme.wall_smooth, self.wall_way / STEP_MS);
        if self.wall_pic.map(|p| p.1) != Some(Some(now)) {
            let px = gradient(w, h, Theme::rgb(now.0), Theme::rgb(now.1), now.2, now.3 * STEP_MS);
            let sent = gpu.upload(id, (0, 0), w, h, &px);
            self.wall_pic = Some((id, sent.then_some(now)));
            self.wall_px = px;
            if !sent {
                return None;
            }
        }
        Some((id, w, h))
    }

    /// The entry that shows the wallpaper in `r` of the screen, as if it all lay behind: `pic` from [`wallpaper_pic`](Self::wallpaper_pic).
    pub(crate) fn wallpaper_entry(&self, pic: (u8, i32, i32), r: Rect) -> [u32; 8] {
        Entry::scaled_fine(pic.0, self.wallpaper_src(pic, r), r, false)
    }

    /// What of the wallpaper's picture lies behind `r` of the screen, in 64ths of a pixel.
    pub(crate) fn wallpaper_src(&self, (_, w, h): (u8, i32, i32), r: Rect) -> Rect {
        let (sw, sh) = (self.screen.0.max(1), self.screen.1.max(1));
        let (w, h) = (w * Entry::FINE, h * Entry::FINE);
        let (x, y) = (r.x * w / sw, r.y * h / sh);
        Rect::new(x, y, (r.right() * w / sw - x).max(1), (r.bottom() * h / sh - y).max(1))
    }

    /// Where window `i` paints Magic itself, the wallpaper, under what it draws: `map` says where a rectangle of the window lies on the screen, `shows` what
    /// of the window is seen.
    pub(crate) fn magic_entries(&mut self, gpu: &mut dyn SceneGpu, i: usize, map: &dyn Fn(Rect) -> Rect, shows: Rect, entries: &mut Vec<[u32; 8]>) {
        // (an overlay's Magic letters are cut through it over whatever lies below, an app or home: the wallpaper goes under them here. An app and its parts
        // have the wallpaper behind them already)
        let w = &self.wins[i];
        let letters: &[Rect] = if w.kind == crate::Kind::Overlay { w.magic.letters() } else { &[] };
        if w.magic.painted().len() == 0 && letters.is_empty() {
            return;
        }
        let letters = letters.to_vec();
        let Some(pic) = self.wallpaper_pic(gpu) else { return };
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        for r in self.wins[i].magic.painted().chain(letters) {
            let on = map(r).intersect(&shows).intersect(&screen);
            if !on.is_empty() && entries.len() < MAX_ENTRIES {
                entries.push(self.wallpaper_entry(pic, on));
            }
        }
    }

    /// The pools move, if it is their time: a frame is wanted (only while the wallpaper shows somewhere).
    pub(crate) fn animate_wallpaper(&mut self, now_ms: u64) {
        if self.theme.wall_speed == 0 || now_ms < self.particles_rest || now_ms / STEP_MS == self.wall_at / STEP_MS || !self.magic_shows() {
            return;
        }
        // (how far they have come is gathered as time goes by, so that a change of speed does not move them anywhere else at once)
        self.wall_way += now_ms.saturating_sub(self.wall_at).min(100) * self.theme.wall_speed as u64 / 100;
        self.wall_at = now_ms;
        // (a frame for it alone does not make the service busy)
        if !self.dirty {
            self.particles_frame = true;
        }
        self.dirty = true;
    }
}

/// How many entries the scene may have from windows' own Magic.
const MAX_ENTRIES: usize = 200;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wallpaper_stays_between_its_two_colours_and_moves_slowly() {
        let (a, b) = (0x102060, 0xC04080);
        let one = gradient(54, 117, a, b, 50, 0);
        assert!(one.iter().all(|&p| (0x10..=0xC0).contains(&(p >> 16 & 255)) && (0x20..=0x40).contains(&(p >> 8 & 255))));
        // (both colours show, almost as they are)
        assert!(one.iter().any(|&p| (p >> 16 & 255) < 0x30) && one.iter().any(|&p| (p >> 16 & 255) > 0xA0));
        let soon = gradient(54, 117, a, b, 50, STEP_MS);
        let later = gradient(54, 117, a, b, 50, 10_000);
        let far = |x: &[u32], y: &[u32]| x.iter().zip(y).map(|(&p, &q)| ((p >> 16 & 255) as i32 - (q >> 16 & 255) as i32).abs()).max().unwrap_or(0);
        assert!(far(&one, &soon) <= 4 && far(&one, &later) > 20, "{} {}", far(&one, &soon), far(&one, &later));
        // (smoother: less of each colour by itself)
        let pure = |x: &[u32]| x.iter().filter(|&&p| !(0x30..=0xA0).contains(&(p >> 16 & 255))).count();
        let (hard, soft) = (pure(&gradient(54, 117, a, b, 0, 0)), pure(&gradient(54, 117, a, b, 100, 0)));
        assert!(hard > pure(&one) && pure(&one) > soft, "{hard} {} {soft}", pure(&one));
    }
}
