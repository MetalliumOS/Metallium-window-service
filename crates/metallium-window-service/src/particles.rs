//! Particles drifting up through Magic (the look's `Theme::PARTICLES`). They are drawn straight over the wallpaper, under every window: Magic is where a page lets the
//! wallpaper through, so they show there and nowhere else, never over text or a symbol, and no program draws anything for them. Each is a soft dot whose place
//! follows from the clock alone.

use crate::scene::{Entry, SceneGpu, OPAQUE};
use crate::{Kind, Pages, Rect, SoftMeasure, WindowService};
use alloc::vec::Vec;
use metallium_draw::{Cmd, CommandList, Images};
use metallium_window_proto::{Theme, MAGIC_IMAGE};

/// How many there are, how often they move (milliseconds), the size of the dot's picture, and the most entries a scene has.
const COUNT: u64 = 100;
/// The particles move on the wallpaper's steps, both in one frame: 15 a second (they were 30, which kept the GPU and a core busy and the phone hot).
const STEP_MS: u64 = crate::wallpaper::STEP_MS;
const DOT: i32 = 24;
/// The dots lie in rows of [`ACROSS`] in one picture (one long row would be wider than the display driver makes a picture), one for each of this many colours between the wallpaper's two: so many that a particle going from one colour's
/// place to the other's fades, and does not step.
const TINTS: i32 = 64;
const ACROSS: i32 = 16;
/// And at each of these strengths (from 60 % of the look's to all of it): the strength is in the picture, so that a particle is one plain draw (a faded
/// entry costs the display driver two, through a picture of its own).
const LEVELS: i32 = 4;
/// That picture's size each way.
const ATLAS: (i32, i32) = (DOT * ACROSS, DOT * (TINTS * LEVELS / ACROSS));

/// Where the dot of colour `k` at strength `level` lies in the dots' picture.
fn cell(k: i32, level: i32) -> (i32, i32) {
    let n = level * TINTS + k;
    (n % ACROSS * DOT, n / ACROSS * DOT)
}
pub(crate) const SCENE_ENTRIES: usize = 256;
/// How many drift in a recents card (as thick as on the screen, the card being smaller), and the scene's entries that particles leave for what comes after.
const IN_CARD: u64 = 40;
const CARD_SPARE: usize = 60;
/// How long after a session's tiles or first app have drawn the particles come.
const SETTLE_MS: u64 = 700;

/// The smallest rectangle with both in it.
fn around(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

/// Take `c` out of each of `rects`: what is left of one is at most four pieces (above, below, left and right of it).
fn cover(rects: &mut Vec<(Rect, Rect)>, c: Rect) {
    if c.is_empty() || rects.iter().all(|r| r.0.intersect(&c).is_empty()) {
        return;
    }
    let mut left = Vec::with_capacity(rects.len() + 3);
    for &(r, whole) in rects.iter() {
        let i = r.intersect(&c);
        if i.is_empty() {
            left.push((r, whole));
            continue;
        }
        let pieces = [
            Rect::new(r.x, r.y, r.w, i.y - r.y),
            Rect::new(r.x, i.bottom(), r.w, r.bottom() - i.bottom()),
            Rect::new(r.x, i.y, i.x - r.x, i.h),
            Rect::new(i.right(), i.y, r.right() - i.right(), i.h),
        ];
        left.extend(pieces.into_iter().filter(|p| !p.is_empty()).map(|p| (p, whole)));
    }
    *rects = left;
}

/// The Magic a window's list paints itself (where it draws [`MAGIC_IMAGE`]), the places it leaves open with the strong grey tint over them, and the places drawn over it that a particle may not touch: text, symbols, images.
#[derive(Default)]
pub(crate) struct Magic {
    /// (what is left of it to see, and the shape it was painted with: what it is, a tile or a slider, is told by that, not by the pieces)
    at: Vec<(Rect, Rect)>,
    open: Vec<(Rect, Rect)>,
    clear: Vec<Rect>,
    /// Where it has Magic letters, which are cut through the window: what is behind them has to be the wallpaper.
    letters: Vec<Rect>,
}

impl Magic {
    /// Where the list paints the wallpaper itself, as far as it shows.
    pub(crate) fn painted(&self) -> impl ExactSizeIterator<Item = Rect> + '_ {
        self.at.iter().map(|a| a.0)
    }

    /// The places of its Magic letters.
    pub(crate) fn letters(&self) -> &[Rect] {
        &self.letters
    }

    /// `tint`: the look's `tile_alpha`, the strength of the strong grey tint wherever there is Magic.
    pub(crate) fn of(list: &CommandList, images: &dyn Images, tint: u8) -> Magic {
        let mut m = Magic::default();
        let tinted = |c: &Cmd| matches!(*c, Cmd::FillBlend { alpha, .. } | Cmd::FillRound { alpha, .. } if alpha == tint as u32);
        if !list.commands().iter().any(|c| tinted(c) || crate::is_magic_ink(c) || matches!(c, Cmd::BlitScaled { image, .. } if image.0 == MAGIC_IMAGE)) {
            return m;
        }
        let bounds = list.damage_per_command(images, &SoftMeasure);
        let mut clips: Vec<Rect> = Vec::new();
        for (c, b) in list.commands().iter().zip(bounds) {
            match *c {
                Cmd::PushClip(r) => {
                    let r = Rect::new(r.x, r.y, r.w, r.h);
                    clips.push(clips.last().map_or(r, |top| r.intersect(top)));
                }
                Cmd::PopClip => {
                    clips.pop();
                }
                Cmd::BlitScaled { image, dst, .. } if image.0 == MAGIC_IMAGE => {
                    let dst = Rect::new(dst.x, dst.y, dst.w, dst.h);
                    let r = clips.last().map_or(dst, |top| dst.intersect(top));
                    if !r.is_empty() {
                        m.at.push((r, r));
                    }
                }
                // (solid colour over Magic: none there any more)
                Cmd::Fill { r, .. } | Cmd::FillBlend { r, alpha: 255.., .. } | Cmd::FillRound { r, alpha: 255.., .. } => {
                    let r = Rect::new(r.x, r.y, r.w, r.h);
                    let r = clips.last().map_or(r, |top| r.intersect(top));
                    cover(&mut m.at, r);
                    cover(&mut m.open, r);
                }
                // (a tint with no picture under it: what shows through there)
                Cmd::FillBlend { r, .. } | Cmd::FillRound { r, .. } if tinted(c) => {
                    let r = Rect::new(r.x, r.y, r.w, r.h);
                    let r = clips.last().map_or(r, |top| r.intersect(top));
                    if !r.is_empty() && !m.at.iter().any(|a| a.0.intersect(&r) == r) {
                        m.open.push((r, r));
                    }
                }
                Cmd::Label { .. } | Cmd::Text { .. } | Cmd::Mono { .. } | Cmd::Poly { .. } | Cmd::Blit { .. } | Cmd::BlitScaled { .. } => {
                    if crate::is_magic_ink(c) {
                        let r = Rect::new(b.x, b.y, b.w, b.h);
                        let r = clips.last().map_or(r, |top| r.intersect(top));
                        if !r.is_empty() {
                            m.letters.push(r);
                        }
                    }
                    if !b.is_empty() {
                        m.clear.push(Rect::new(b.x, b.y, b.w, b.h));
                    }
                }
                _ => {}
            }
        }
        m
    }
}

/// `r`, a rectangle of a window `height` high, as it shows while the window's page is pulled down (`pull`: from which row, how far): what is above that row where
/// it was, the rest that much lower and cut at the window's bottom.
fn pulled(r: Rect, pull: (i32, i32), height: i32) -> impl Iterator<Item = Rect> {
    let (top, by) = pull;
    let pieces = if by > 0 {
        let above = Rect::new(r.x, r.y, r.w, r.bottom().min(top) - r.y);
        let y = r.y.max(top);
        [above, Rect::new(r.x, y + by, r.w, r.bottom().min(height - by) - y)]
    } else {
        [r, Rect::new(0, 0, 0, 0)]
    };
    pieces.into_iter().filter(|p| !p.is_empty())
}

/// The sine of `step` direction steps (`Theme::DIRECTION_STEP` degrees each), in thousandths.
fn sine(step: u8) -> i64 {
    const QUARTER: [i64; 7] = [0, 259, 500, 707, 866, 966, 1000];
    let s = step as usize % 24;
    let v = QUARTER[if s % 12 <= 6 { s % 12 } else { 12 - s % 12 }];
    if s < 12 {
        v
    } else {
        -v
    }
}

/// Number `k` of particle `i`'s own, 0 to 9999: well mixed, so that no two of a particle's numbers, nor two particles', go together.
fn own(i: u64, k: u64) -> u64 {
    let mut z = (i * 31 + k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) % 10_000
}

/// Where particle `i` starts, across and down, in ten thousandths: spread evenly over the field, each far from the others (the R2 sequence).
fn start(i: u64) -> (u64, u64) {
    (i * 7549 % 10_000, i * 5698 % 10_000)
}

/// How large a dot of blur `blur` is drawn, in percent of a sharp one's size: past 50 it spreads, to twice as wide at 100 and four times at 200.
fn spread(blur: u8) -> i32 {
    100 + (blur.min(200) as i32 - 50).max(0) * 2
}

/// What of the dots' picture shows in `part` of a particle lying at `d`, its dot at `tint`. **Every particle's picture is cut here.** In 64ths of a texel:
/// the dot is stretched many times over, so a cut rounded to whole texels makes what is left of a particle jump as it moves (it flickered where Magic cuts
/// particles: a slider, the letters' squares).
fn dot_src(tint: (i32, i32), d: Rect, part: Rect) -> Rect {
    let of = |v: i32, size: i32| (v as i64 * (DOT * Entry::FINE) as i64 / size.max(1) as i64) as i32;
    Rect::new(tint.0 * Entry::FINE + of(part.x - d.x, d.w), tint.1 * Entry::FINE + of(part.y - d.y, d.h), of(part.w, d.w).max(1), of(part.h, d.h).max(1))
}

/// The entry that draws `part` of a particle lying at `d`.
fn dot_entry(id: u8, tint: (i32, i32), d: Rect, part: Rect) -> [u32; 8] {
    Entry::scaled_fine(id, dot_src(tint, d, part), part, true)
}

/// `a` and `b` mixed, `k` of [`TINTS`] - 1 of the way from the first to the second.
fn between(a: u32, b: u32, k: i32) -> u32 {
    let mix = |s: u32| ((a >> s & 255) * (TINTS - 1 - k) as u32 + (b >> s & 255) * k as u32) / (TINTS - 1) as u32;
    mix(16) << 16 | mix(8) << 8 | mix(0)
}

/// The colour a particle over `c` lights it to: `c` screened by itself (brighter, of the same hue, never white unless `c` is).
fn screened(c: u32) -> u32 {
    let of = |s: u32| {
        let c = c >> s & 255;
        255 - (255 - c) * (255 - c) / 255
    };
    of(16) << 16 | of(8) << 8 | of(0)
}

/// A dot of colour `tint` (`0xRRGGBB`), premultiplied, as soft as `blur` (0 to 200) says: from a sharp disc, by way of solid in the middle and gone at the rim (50) and all glow (100), to a faint haze.
fn dot(blur: u8, tint: u32) -> alloc::vec::Vec<u32> {
    let b = blur.min(200) as i64;
    let c = DOT - 1;
    (0..DOT * DOT)
        .map(|i| {
            let (x, y) = (2 * (i % DOT) - c, 2 * (i / DOT) - c);
            let a = (255 * (c * c - x * x - y * y).max(0) / (c * c)) as i64;
            // (up to the middle the solid heart shrinks; past it what is left of the heart melts into a glow)
            let a = if b <= 50 {
                (a * (1200 - 21 * b) / 100).min(255)
            } else if b <= 100 {
                let (heart, glow) = ((a * 3 / 2).min(255), a * a / 255);
                heart + (glow - heart) * (b - 50) / 50
            } else {
                let glow = a * a / 255;
                glow + (glow * a / 255 - glow) * (b - 100) / 100
            } as u32;
            let of = |s: u32| (tint >> s & 255) * a / 255;
            a << 24 | of(16) << 16 | of(8) << 8 | of(0)
        })
        .collect()
}

impl<P: Pages> WindowService<P> {
    /// Whether Magic may be on the screen: at home, or an app in front whose page is open somewhere.
    pub(crate) fn magic_shows(&self) -> bool {
        // (recents' cards have theirs, and so have the tiles leaving as an app is started)
        if !self.cards.is_empty() || self.wave_holds() {
            return true;
        }
        if self.wins.iter().any(|w| w.kind != Kind::Wallpaper && !(w.magic.at.is_empty() && w.magic.open.is_empty() && (w.kind != Kind::Overlay || w.magic.letters.is_empty())) && self.is_shown(w)) {
            return true;
        }
        let Some(top) = self.top_app() else { return true };
        let Some(client) = self.wins.iter().find(|w| w.id == top).map(|w| w.client) else { return true };
        self.wins.iter().filter(|w| w.id == top || (w.client == client && w.kind == Kind::Popup && self.is_shown(w))).any(|w| w.scene.tiles.iter().any(|&t| t != OPAQUE))
    }

    /// Hold the particles still for `ms`: the machine has other things to do than redraw for them.
    pub fn rest_particles(&mut self, ms: u64) {
        self.particles_rest = self.clock + ms;
    }

    /// Whether there is anything to put particles on yet: the lock screen at once; a session's screen a moment after an app has drawn, or the home screen's
    /// tiles (what paints Magic there), and from then on. Not over a session that is still loading.
    fn settle(&mut self, now_ms: u64) -> bool {
        // (the lock screen's window stays after the login, out of sight: only a locked session is behind it)
        if self.session_locked && self.locked().is_some() {
            self.particles_since = None;
            return true;
        }
        if self.session_locked {
            self.particles_since = None;
            return false;
        }
        // (the pieces of home with tiles on them, seen, their copy of the wallpaper there: other programs' Magic off the screen, and a picture not sent yet,
        // are nothing to see)
        let tiles = self.home_tiles();
        let app = self.top_app().is_some_and(|t| self.wins.iter().any(|w| w.id == t && w.frame.is_some()));
        match self.particles_since {
            // (there: they stay)
            Some((_, usize::MAX)) => true,
            // (still coming: the wait starts again with each piece)
            Some((_, seen)) if tiles > seen => {
                self.particles_since = Some((now_ms, tiles));
                false
            }
            Some((since, _)) => {
                let there = now_ms.saturating_sub(since) >= SETTLE_MS;
                if there {
                    self.particles_since = Some((since, usize::MAX));
                }
                there
            }
            None => {
                if app || tiles > 0 {
                    self.particles_since = Some((now_ms, tiles));
                }
                false
            }
        }
    }

    /// How many of the launcher's home windows show tiles. Home's tiles are places its black page leaves open over its wallpaper: so the wallpaper has to be
    /// there, its picture sent, and a piece of the page seen that is filled here and open there.
    fn home_tiles(&self) -> usize {
        let wall = |w: &crate::Win| w.kind == Kind::Wallpaper && self.is_launcher(w.client) && w.frame.is_some();
        if !self.wins.iter().any(wall) {
            return 0;
        }
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        (0..self.wins.len())
            .filter(|&i| {
                let w = &self.wins[i];
                let filled = w.frame.as_ref().is_some_and(|f| f.list.commands().iter().any(|c| matches!(c, Cmd::Fill { .. } | Cmd::FillBlend { .. })));
                w.kind == Kind::Home && self.is_launcher(w.client) && self.is_shown(w) && filled && w.scene.tiles.iter().any(|&t| t != OPAQUE) && !self.scene_place(i).1.intersect(&screen).is_empty()
            })
            .count()
    }

    /// The particles move, if it is their time: a frame is wanted.
    pub(crate) fn animate_particles(&mut self, now_ms: u64) {
        let ready = self.theme.particles() && self.settle(now_ms);
        // (there from now on: shown even if they stand still)
        self.dirty |= ready && !self.particles_ready;
        self.particles_ready = ready;
        let pace = match self.theme.particle_speed {
            Theme::PARTICLES_STILL => 0,
            v => v as u64,
        };
        if !ready || pace == 0 || now_ms < self.particles_rest || now_ms / STEP_MS == self.particles_at / STEP_MS || !self.magic_shows() {
            return;
        }
        // (how far they have come, across and down: gathered as time goes by, so that a change of speed or direction turns them where they are)
        let passed = now_ms.saturating_sub(self.particles_at).min(100);
        let far = (passed * pace) as i64;
        // (the sway slows with the drift: at a low speed it was nearly all that moved, and went as fast as ever. No faster than it was for a high one)
        self.particles_sway += passed * pace.min(100);
        let step = self.theme.particle_direction;
        self.particles_way.0 += far * sine(step);
        self.particles_way.1 -= far * sine(step + 6);
        self.particles_at = now_ms;
        // (a frame for them alone does not make the service busy: it still sleeps between its steps)
        self.particles_frame = !self.dirty;
        self.dirty = true;
    }

    /// Whether the frame wanted now is the particles' alone (asked once).
    pub fn take_particles_frame(&mut self) -> bool {
        core::mem::take(&mut self.particles_frame)
    }

    /// The dots' picture ([`TINTS`] of them, each a screen of one of the colours from the wallpaper's first to its second); `None` when there is no
    /// picture to spare, or the GPU refused it (then `ok` is false).
    fn dot_picture(&mut self, gpu: &mut dyn SceneGpu, ok: &mut bool) -> Option<u8> {
        let now = (self.theme.particle_blur, self.theme.particle_opacity, self.theme.color_a, self.theme.color_b);
        if self.particles_pic.map(|p| p.1) != Some(Some(now)) {
            let id = match self.particles_pic {
                Some((id, _)) => id,
                None => self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, ATLAS.0, ATLAS.1))? as u8,
            };
            self.scene_ids[id as usize] = true;
            // (all of them at once: one upload)
            let mut atlas = alloc::vec![0u32; (ATLAS.0 * ATLAS.1) as usize];
            for k in 0..TINTS {
                let tint = screened(between(Theme::rgb(now.2), Theme::rgb(now.3), k));
                let full = dot(now.0, tint);
                for level in 0..LEVELS {
                    let strength = now.1.min(100) as u32 * 255 * (60 + level as u32 * 40 / (LEVELS - 1) as u32) / 10_000;
                    let (x, y) = cell(k, level);
                    for (row, from) in full.chunks_exact(DOT as usize).enumerate() {
                        let at = (y as usize + row) * ATLAS.0 as usize + x as usize;
                        for (to, &p) in atlas[at..at + DOT as usize].iter_mut().zip(from) {
                            // (premultiplied: every part of the pixel weaker alike)
                            *to = [24, 16, 8, 0].iter().fold(0, |q, &s| q | (((p >> s & 255) * strength + 127) / 255) << s);
                        }
                    }
                }
            }
            if !gpu.upload(id, (0, 0), ATLAS.0, ATLAS.1, &atlas) {
                // (drawn again next time)
                self.particles_pic = Some((id, None));
                *ok = false;
                return None;
            }
            self.particles_pic = Some((id, Some(now)));
        }
        self.particles_pic.map(|p| p.0)
    }

    /// Where in the dots' picture the dot for a particle at `d` of the screen begins: the one of the wallpaper's colour there.
    fn tint_at(&self, d: Rect, level: i32) -> (i32, i32) {
        let (w, h) = ((self.screen.0 / crate::wallpaper::SCALE).max(8), (self.screen.1 / crate::wallpaper::SCALE).max(8));
        if self.wall_px.len() != (w * h) as usize {
            return cell(0, level);
        }
        // (where the particle's middle is, in 256ths of a wallpaper pixel from the first pixel's middle: the four pixels round it, each by how near)
        let at = |v: i32, screen: i32, n: i32| ((v as i64 * n as i64 * 256 / screen.max(1) as i64) - 128).clamp(0, (n - 1) as i64 * 256);
        let (x, y) = (at(d.x + d.w / 2, self.screen.0, w), at(d.y + d.h / 2, self.screen.1, h));
        // (how far along from the first colour to the second the pixel there is)
        let (a, b) = (Theme::rgb(self.theme.color_a), Theme::rgb(self.theme.color_b));
        let of = |c: u32, s: u32| (c >> s & 255) as i64;
        let (mut along, mut whole) = (0, 0);
        for s in [16, 8, 0] {
            let px = |dx: i64, dy: i64| of(self.wall_px[((y / 256 + dy).min(h as i64 - 1) * w as i64 + (x / 256 + dx).min(w as i64 - 1)) as usize], s);
            let (fx, fy) = (x % 256, y % 256);
            let p = (px(0, 0) * (256 - fx) * (256 - fy) + px(1, 0) * fx * (256 - fy) + px(0, 1) * (256 - fx) * fy + px(1, 1) * fx * fy) / 256;
            along += (p - of(a, s) * 256) * (of(b, s) - of(a, s));
            whole += (of(b, s) - of(a, s)) * (of(b, s) - of(a, s)) * 256;
        }
        let k = ((along * (TINTS - 1) as i64 + whole / 2) / whole.max(1)).clamp(0, TINTS as i64 - 1);
        cell(k as i32, level)
    }

    /// Particle `i` within `field` as it is now: its square, and which of the [`LEVELS`] of strength it has.
    fn flake(&self, i: u64, field: Rect, largest: i32) -> (Rect, i32) {
        // (numbers of its own for each, the same every frame)
        let r = |k: u64| own(i, k);
        let own_size = (6 + r(0) % 13) as i32 * self.screen.0.max(360) / 1080;
        let sharp = own_size * self.theme.particle_size as i32 / 100;
        let size = (sharp * spread(self.theme.particle_blur) / 100).min(largest).max(3);
        // (the smaller ones are further off: slower and fainter)
        let speed = 12 + (own_size.min(largest).max(3) as u64) * 3 + r(1) % 20;
        // (it sways as it goes: a smooth wave of its own length, made of two half parabolas)
        let period = 3000 + r(3) % 4000;
        let p = ((self.particles_sway / 100 + r(4) * period / 10_000) % period * 2000 / period) as i64;
        let (half, sign) = if p < 1000 { (p, 1) } else { (p - 1000, -1) };
        let sway = sign * half * (1000 - half) / 250 * (8 + r(5) % 28) as i64 / 1000;
        // (on its way, round the field's edges and back; it sways across the way)
        let along = |start: u64, way: i64, span: i32| ((start as i64 * span as i64 / 10_000 + way / 100_000 * speed as i64 / 1000).rem_euclid(span.max(1) as i64)) as i32 - size / 2;
        let across = self.theme.particle_direction;
        let x = field.x + along(start(i).0, self.particles_way.0, field.w) + (sway * sine(across + 6) / 1000) as i32;
        let y = field.y + along(start(i).1, self.particles_way.1, field.h) + (sway * sine(across) / 1000) as i32;
        // (each between 6 and 10 tenths of the look's strength)
        (Rect::new(x, y, size, size), (r(7) % LEVELS as u64) as i32)
    }

    /// The particles over the wallpaper, put into `entries` at `at`. `false` when the GPU refused the dot's picture.
    pub(crate) fn particle_entries(&mut self, gpu: &mut dyn SceneGpu, at: usize, entries: &mut Vec<[u32; 8]>) -> bool {
        let mut ok = true;
        if !self.theme.particles() || !self.particles_ready {
            return ok;
        }
        let Some(id) = self.dot_picture(gpu, &mut ok) else { return ok };
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        let mut flakes = Vec::new();
        for i in 0..COUNT.min(SCENE_ENTRIES.saturating_sub(entries.len()) as u64) {
            let (d, level) = self.flake(i, screen, i32::MAX);
            let (x, y) = self.tint_at(d, level);
            flakes.push(dot_entry(id, (x, y), d, d));
        }
        entries.splice(at..at, flakes);
        ok
    }

    /// The particles into the background picture of the launch wave, `1 / by` of the screen's size: those over the wallpaper, whole, each once, however
    /// many tiles show them (cut to each tile they were more pieces than a scene holds, and which were left out changed: flicker). At most `most`.
    pub(crate) fn wave_particles(&mut self, gpu: &mut dyn SceneGpu, by: i32, most: usize, entries: &mut Vec<[u32; 8]>) -> bool {
        let mut ok = true;
        if !self.theme.particles() || !self.particles_ready {
            return ok;
        }
        let Some(id) = self.dot_picture(gpu, &mut ok) else { return ok };
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        let small = Rect::new(0, 0, screen.w / by, screen.h / by);
        for i in 0..COUNT.min(most as u64) {
            let (d, level) = self.flake(i, screen, i32::MAX);
            let tint = self.tint_at(d, level);
            let d = Rect::new(d.x / by, d.y / by, (d.w / by).max(1), (d.h / by).max(1));
            let part = d.intersect(&small);
            if !part.is_empty() {
                entries.push(dot_entry(id, tint, d, part));
            }
        }
        ok
    }

    /// The particles over the wallpaper in the recents card at `d`: the screen's, fitted into the card.
    pub(crate) fn card_particles(&mut self, gpu: &mut dyn SceneGpu, d: Rect, entries: &mut Vec<[u32; 8]>) -> bool {
        let mut ok = true;
        if !self.theme.particles() || !self.particles_ready {
            return ok;
        }
        let Some(id) = self.dot_picture(gpu, &mut ok) else { return ok };
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        for i in 0..IN_CARD {
            let (f, level) = self.flake(i, screen, i32::MAX);
            let tint = self.tint_at(f, level);
            let f = Self::fit_in_card(f, d, screen);
            let part = f.intersect(&d).intersect(&screen);
            if part.is_empty() || entries.len() + CARD_SPARE >= SCENE_ENTRIES {
                continue;
            }
            entries.push(dot_entry(id, tint, f, part));
        }
        ok
    }

    /// The particles of the Magic window `i` paints itself. **Called after the window's wallpaper quads and before its picture**, which is open where it
    /// paints Magic, with its writing over them: the same particles as over the wallpaper, each whole and once. (They were
    /// drawn over the picture, cut to each piece of Magic and round the writing: a grid of squares made more pieces than a scene holds, and which were left
    /// out changed from frame to frame: flicker.) `at` is where the list's origin is on the screen, `shows` what of the window is seen. `fit`: the window is
    /// in a recents card, and what is here on the screen shows there (the card, and the place on the screen it stands for).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn window_particles(&mut self, gpu: &mut dyn SceneGpu, i: usize, at: (i32, i32), shows: Rect, fit: Option<(Rect, Rect)>, entries: &mut Vec<[u32; 8]>) -> bool {
        let mut ok = true;
        let w = &self.wins[i];
        if !self.theme.particles() || !self.particles_ready || w.kind == Kind::Wallpaper || w.magic.at.is_empty() {
            return ok;
        }
        let Some(id) = self.dot_picture(gpu, &mut ok) else { return ok };
        let w = &self.wins[i];
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        // (a pulled page's Magic has moved down with it)
        let (pull, height) = if w.kind == Kind::App { (w.pull, w.scene.pic.map_or(0, |p| p.2)) } else { ((0, 0), 0) };
        // (never beyond the window's picture: one the size of a tile may paint the whole screen's wallpaper, and be given the view round it as what shows)
        let (_, _, size) = self.scene_place(i);
        let seen = shows.intersect(&screen).intersect(&Rect::new(at.0, at.1, size.0, size.1));
        let w = &self.wins[i];
        let painted: Vec<Rect> = w.magic.at.iter().flat_map(|a| pulled(a.0, pull, height)).map(|r| Rect::new(r.x + at.0, r.y + at.1, r.w, r.h).intersect(&seen)).filter(|r| !r.is_empty()).collect();
        let fitted = |r: Rect| fit.map_or(r, |(card, from)| Self::fit_in_card(r, card, from));
        for k in 0..COUNT {
            let (d, level) = self.flake(k, screen, i32::MAX);
            // (cut to what holds all the Magic it touches, and no further: a window may be see-through round it, as a tile coming or going is. One piece
            // still: between two pieces of one window there is something solid, or the screen's own particle at the same place)
            let Some(on) = painted.iter().filter(|p| !p.intersect(&d).is_empty()).copied().reduce(around) else { continue };
            let tint = self.tint_at(d, level);
            let (d, part) = (fitted(d), fitted(d.intersect(&on)).intersect(&screen));
            if !part.is_empty() && entries.len() + CARD_SPARE < SCENE_ENTRIES {
                entries.push(dot_entry(id, tint, d, part));
            }
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_shapes_over_magic_leave_pieces_that_still_know_what_they_were() {
        // (a tile with an icon's bar across it: two pieces, both of a tile, neither a slider)
        let tile = Rect::new(0, 0, 400, 400);
        let mut at = alloc::vec![(tile, tile)];
        cover(&mut at, Rect::new(0, 60, 400, 20));
        assert_eq!(at, [(Rect::new(0, 0, 400, 60), tile), (Rect::new(0, 80, 400, 320), tile)]);
    }

    #[test]
    fn magic_moves_down_with_a_pulled_page() {
        // (a page pulled 100 down from row 200: a piece across that row parts there, one below it moves, one above stays)
        let at = |r| pulled(r, (200, 100), 1000).collect::<Vec<_>>();
        assert_eq!(at(Rect::new(0, 150, 50, 100)), [Rect::new(0, 150, 50, 50), Rect::new(0, 300, 50, 50)]);
        assert_eq!(at(Rect::new(0, 400, 50, 100)), [Rect::new(0, 500, 50, 100)]);
        assert_eq!(at(Rect::new(0, 50, 50, 100)), [Rect::new(0, 50, 50, 100)]);
    }

    #[test]
    fn a_cut_particle_keeps_its_picture_where_it_is() {
        // (a particle 150 across, cut ever further in from its left: each screen pixel of it keeps the same place in the dot, to a 64th of a texel)
        let d = Rect::new(100, 100, 150, 150);
        let tint = (48, 24);
        for cut in 0..150 {
            let e = dot_entry(3, tint, d, Rect::new(d.x + cut, d.y + cut, d.w - cut, d.h - cut));
            let (sx, sy) = ((e[2] & 0xFFFF) as i32, (e[2] >> 16) as i32);
            let want = cut * DOT * Entry::FINE / d.w;
            assert_eq!((sx - tint.0 * Entry::FINE, sy - tint.1 * Entry::FINE), (want, want), "cut {cut}");
        }
    }

    #[test]
    fn the_particles_start_spread_over_the_whole_field() {
        // (a field cut in 4 across and 5 down: every part has its share of the 100)
        let mut parts = [0u32; 20];
        for i in 0..COUNT {
            let (x, y) = start(i);
            parts[(y * 5 / 10_000 * 4 + x * 4 / 10_000) as usize] += 1;
        }
        assert!(parts.iter().all(|&n| (3..=7).contains(&n)), "{parts:?}");
    }
}
