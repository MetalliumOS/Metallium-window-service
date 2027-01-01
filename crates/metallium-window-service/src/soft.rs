//! Scenes drawn by the CPU: for a machine whose display driver keeps no pictures (no GPU, or one that was given up), and for the tests. The same entries as the GPU's, drawn
//! the same way: pictures replaced or blended (premultiplied), only the rectangles a tiles entry names, glass shaded with `metallium_glass` (the blur, tint, rim and corners
//! the entry carries; no colour fringe, rim line or sharp rim, as on the GPU).

use super::*;
use metallium_glass::{Glass, Scratch};

/// The pictures of a CPU-drawn scene, kept between frames.
pub struct SoftScene {
    pics: Vec<Option<(i32, i32, Vec<u32>)>>,
    scratch: Scratch,
    /// Uploads taken, and pixels drawn from tile rectangles in the last scene (for the tests).
    pub uploads: usize,
    pub tile_px: usize,
}

impl Default for SoftScene {
    fn default() -> Self {
        SoftScene { pics: (0..SCENE_PICS).map(|_| None).collect(), scratch: Scratch::default(), uploads: 0, tile_px: 0 }
    }
}

/// A [`SoftScene`] drawing into `buf` (`stride` words a row, `size` pixels: the screen): the [`SceneGpu`] to give [`WindowService::compose_scene`].
pub struct SoftFrame<'a> {
    pub soft: &'a mut SoftScene,
    pub buf: &'a mut [u32],
    pub stride: usize,
    pub size: (i32, i32),
}

/// `src` (premultiplied, alpha in the top byte) over `dst` (opaque 0x00RRGGBB).
fn over(src: u32, dst: u32) -> u32 {
    let a = src >> 24;
    if a == 0xFF {
        return src & 0xFF_FFFF;
    }
    let ch = |v: u32, s: u32| (v >> s) & 0xFF;
    let c = |s: u32| ((ch(src, s) + (ch(dst, s) * (255 - a) + 127) / 255).min(255)) << s;
    c(16) | c(8) | c(0)
}

fn place(v: u32) -> (i32, i32) {
    ((v & 0xFFFF) as u16 as i16 as i32, (v >> 16) as u16 as i16 as i32)
}

/// A premultiplied pixel `keep` (of 255) as strong: every channel, alpha too, scaled.
fn scale_px(p: u32, keep: u32) -> u32 {
    let c = |s: u32| ((p >> s & 0xFF) * keep / 255) << s;
    c(0) | c(8) | c(16) | c(24)
}

fn size(v: u32) -> (i32, i32) {
    ((v & 0xFFFF) as i32, (v >> 16) as i32)
}

impl SoftFrame<'_> {
    /// The part `(sx, sy, w, h)` of picture `p` (`pw` wide) at `(x, y)` of the screen, clipped to it: blended, or replacing what is there.
    #[allow(clippy::too_many_arguments)]
    fn copy(&mut self, p: &[u32], pw: i32, ph: i32, (sx, sy, w, h): (i32, i32, i32, i32), (x, y): (i32, i32), blend: bool) -> usize {
        let (sw, shh) = self.size;
        // (what is both inside the picture and on the screen)
        let (c0, c1) = (0.max(-sx).max(-x), w.min(pw - sx).min(sw - x));
        let (r0, r1) = (0.max(-sy).max(-y), h.min(ph - sy).min(shh - y));
        if c0 >= c1 || r0 >= r1 {
            return 0;
        }
        for r in r0..r1 {
            // (the clip's columns added before the casts: `x` or `sx` may be negative, `x + c0` and `sx + c0` are not)
            let from = ((sy + r) * pw) as usize;
            let to = (y + r) as usize * self.stride;
            let (src, dst) = (&p[from + (sx + c0) as usize..from + (sx + c1) as usize], &mut self.buf[to + (x + c0) as usize..to + (x + c1) as usize]);
            if blend {
                for (d, &s) in dst.iter_mut().zip(src) {
                    *d = over(s, *d);
                }
            } else {
                for (d, &s) in dst.iter_mut().zip(src) {
                    *d = s & 0xFF_FFFF;
                }
            }
        }
        ((c1 - c0) * (r1 - r0)) as usize
    }
}

impl SoftFrame<'_> {
    /// The part `(sx, sy, w, h)` of picture `p` fitted into `(x, y, dw, dh)` of the screen (nearest pixel), clipped to it.
    fn scaled(&mut self, p: &[u32], pw: i32, ph: i32, (sx, sy, w, h): (i32, i32, i32, i32), fine: i32, (x, y, dw, dh): (i32, i32, i32, i32), blend: bool) {
        let (sw, shh) = self.size;
        let (w, h) = (w.min(pw * fine - sx), h.min(ph * fine - sy));
        if w <= 0 || h <= 0 || dw <= 0 || dh <= 0 || sx < 0 || sy < 0 {
            return;
        }
        for r in y.max(0)..(y + dh).min(shh) {
            let row = ((sy + (r - y) * h / dh) / fine * pw) as usize;
            let to = r as usize * self.stride;
            for c in x.max(0)..(x + dw).min(sw) {
                let s = p[row + ((sx + (c - x) * w / dw) / fine) as usize];
                let d = &mut self.buf[to + c as usize];
                *d = if blend { over(s, *d) } else { s & 0xFF_FFFF };
            }
        }
    }
}

impl SceneGpu for SoftFrame<'_> {
    fn make(&mut self, id: u8, w: i32, h: i32) -> bool {
        let Some(slot) = self.soft.pics.get_mut(id as usize) else { return false };
        if w <= 0 || h <= 0 {
            return false;
        }
        // (a new picture's contents are undefined on the GPU; in the tests it is opaque magenta, so that a part left undrawn shows)
        let junk = if cfg!(test) { 0xFFFF_00FF } else { 0 };
        *slot = Some((w, h, alloc::vec![junk; (w * h) as usize]));
        true
    }

    fn free(&mut self, id: u8) {
        if let Some(slot) = self.soft.pics.get_mut(id as usize) {
            *slot = None;
        }
    }

    fn upload(&mut self, id: u8, (x, y): (i32, i32), w: i32, h: i32, px: &[u32]) -> bool {
        let Some(Some((pw, ph, p))) = self.soft.pics.get_mut(id as usize) else { return false };
        if x < 0 || y < 0 || w < 0 || h < 0 || x + w > *pw || y + h > *ph || px.len() < (w * h) as usize {
            return false;
        }
        for r in 0..h {
            let to = ((y + r) * *pw + x) as usize;
            p[to..to + w as usize].copy_from_slice(&px[(r * w) as usize..((r + 1) * w) as usize]);
        }
        self.soft.uploads += 1;
        true
    }

    fn scene(&mut self, entries: &[[u32; 8]], rects: &[[u32; 2]]) -> bool {
        let (sw, sh) = self.size;
        if sw <= 0 || sh <= 0 || self.stride < sw as usize || self.buf.len() < (sh as usize - 1) * self.stride + sw as usize {
            return false;
        }
        self.soft.tile_px = 0;
        // (what is drawn into a picture (`Entry::target`) is drawn first, into it, and what is drawn on the screen after: each run by this same function)
        if let Some(from) = entries.iter().position(|e| e[0] & 0xFF == 5) {
            let to = from + 1 + entries[from + 1..].iter().position(|e| e[0] & 0xFF == 5).unwrap_or(entries.len() - from - 1);
            let Some((pw, ph, mut px)) = self.soft.pics.get_mut(entries[from][1] as usize).and_then(Option::take) else { return false };
            let mut inner = SoftFrame { soft: &mut *self.soft, buf: &mut px, stride: pw as usize, size: (pw, ph) };
            let mut ok = inner.scene(&entries[from + 1..to], rects);
            px.iter_mut().for_each(|p| *p |= 0xFF00_0000);
            self.soft.pics[entries[from][1] as usize] = Some((pw, ph, px));
            let rest: Vec<[u32; 8]> = entries[..from].iter().chain(entries.get(to + 1..).unwrap_or(&[])).copied().collect();
            ok &= self.scene(&rest, rects);
            return ok;
        }
        // (the pictures are taken out while they are drawn from, and put back at the end)
        let mut pics = core::mem::take(&mut self.soft.pics);
        let mut ok = true;
        for e in entries {
            match e[0] & 0xFF {
                0 => {
                    // (without a size: the whole screen)
                    let (x, y, w, h) = if e[4] == 0 { (0, 0, sw, sh) } else { (place(e[3]).0, place(e[3]).1, size(e[4]).0, size(e[4]).1) };
                    let (x0, y0, x1, y1) = (x.clamp(0, sw), y.clamp(0, sh), (x + w).clamp(0, sw), (y + h).clamp(0, sh));
                    // (faded: the colour over what is there, by what is left of it; black is the only one faded)
                    let fade = e[0] >> 24;
                    for row in y0 as usize..y1 as usize {
                        let line = &mut self.buf[row * self.stride + x0 as usize..row * self.stride + x1 as usize];
                        if fade == 0 {
                            line.fill(e[1] & 0xFF_FFFF);
                        } else {
                            line.iter_mut().for_each(|p| *p = scale_px(*p, fade));
                        }
                    }
                }
                1 | 3 => {
                    let Some(Some((pw, ph, p))) = pics.get(e[1] as usize) else {
                        ok = false;
                        continue;
                    };
                    let (sx, sy) = size(e[2]);
                    let (x, y) = place(e[3]);
                    let (w, h) = size(e[4]);
                    // (a faded picture: its pixels scaled by what is left of it, as the GPU does)
                    let keep = 255 - (e[0] >> 24);
                    let faded: Option<Vec<u32>> = (keep < 255).then(|| p.iter().map(|&q| scale_px(q, keep)).collect());
                    let p = faded.as_ref().unwrap_or(p);
                    if keep == 0 {
                        continue;
                    }
                    if e[0] & 0xFF == 1 && (e[0] >> 16) & 1 == 1 {
                        let (dw, dh) = size(e[5]);
                        // (bit 17: the part is given in finer steps than pixels)
                        let fine = if (e[0] >> 17) & 1 == 1 { crate::scene::Entry::FINE } else { 1 };
                        self.scaled(p, *pw, *ph, (sx, sy, w, h), fine, (x, y, dw, dh), (e[0] >> 8) & 1 == 1);
                        continue;
                    }
                    if e[0] & 0xFF == 1 {
                        self.copy(p, *pw, *ph, (sx, sy, w, h), (x, y), (e[0] >> 8) & 1 == 1);
                        continue;
                    }
                    // only the rectangles named (picture coordinates), clipped to the part of the picture the entry shows; the opaque ones first
                    let (first, opaque, mixed) = (e[5] as usize, e[6] as usize, e[7] as usize);
                    let Some(list) = rects.get(first..first + opaque + mixed) else {
                        ok = false;
                        continue;
                    };
                    for (k, r) in list.iter().enumerate() {
                        let (rx, ry) = size(r[0]);
                        let (rw, rh) = size(r[1]);
                        let (x0, y0, x1, y1) = (rx.max(sx), ry.max(sy), (rx + rw).min(sx + w), (ry + rh).min(sy + h));
                        if x0 >= x1 || y0 >= y1 {
                            continue;
                        }
                        debug_assert!(k >= opaque || (y0..y1).all(|py| (x0..x1).all(|px| p[(py * pw + px) as usize] >> 24 == 0xFF)), "a pixel of an opaque tile is not opaque");
                        self.soft.tile_px += self.copy(p, *pw, *ph, (x0, y0, x1 - x0, y1 - y0), (x + x0 - sx, y + y0 - sy), k >= opaque);
                    }
                }
                // a turned picture (see `Entry::turned`): narrow upright slices, each at its own height
                4 => {
                    let Some(Some((pw, ph, p))) = pics.get(e[1] as usize) else {
                        ok = false;
                        continue;
                    };
                    let ((sx, sy), (x, y), (sw, sh)) = (size(e[2]), place(e[3]), size(e[4]));
                    // (bit 17: the part in 64ths of a pixel, stretched to `e[7]`'s size)
                    let (fine, (w, h)) = if e[0] >> 17 & 1 == 1 { (64, size(e[7])) } else { (1, (sw, sh)) };
                    let keep = 255 - (e[0] >> 24);
                    let faded: Vec<u32> = p.iter().map(|&q| scale_px(q, keep)).collect();
                    let (sin, cos) = ((e[5] & 0xFFFF) as f32 / 32767.0, (e[5] >> 16) as f32 / 32767.0);
                    let (dist, cy) = ((e[6] & 0xFFFF) as f32, (e[6] >> 16) as f32);
                    for d in (0..w).step_by(8) {
                        let step = 8.min(w - d);
                        let col = |d: i32| {
                            let s = dist / (dist - (x + d) as f32 * sin).max(1.0);
                            (((x + d) as f32 * cos * s) as i32, s)
                        };
                        let ((l, s), (r, _)) = (col(d), col(d + step));
                        let top = (cy + (y as f32 - cy) * s) as i32;
                        self.scaled(&faded, *pw, *ph, (sx + d * sw / w.max(1), sy, (step * sw / w.max(1)).max(1), sh), fine, (l, top, r - l, (h as f32 * s) as i32), true);
                    }
                }
                2 => {
                    let k = e[1];
                    let (x, y) = place(e[3]);
                    let (w, h) = size(e[4]);
                    let g = Glass {
                        blur: (k & 0xFF) as i32,
                        radius: ((k >> 8) & 0xFF) as i32,
                        edge: ((k >> 16) & 0xFF) as i32,
                        refract: (k >> 24) as u8 as i8 as i32,
                        tint: e[2] & 0xFF_FFFF,
                        tint_alpha: e[2] >> 24,
                        dispersion: 0,
                        specular: 0,
                        clarity: 0,
                    };
                    metallium_glass::apply(self.buf, self.stride, sw as usize, sh as usize, x, y, w, h, &g, &mut self.soft.scratch);
                }
                _ => ok = false,
            }
        }
        self.soft.pics = core::mem::take(&mut pics);
        ok
    }
}
