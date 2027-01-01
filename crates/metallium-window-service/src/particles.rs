//! Particles drifting up through Magic (the look's `Theme::PARTICLES`). They are drawn straight over the wallpaper, under every window: Magic is where a page lets the
//! wallpaper through, so they show there and nowhere else, never over text or a symbol, and no program draws anything for them. Each is a soft dot whose place
//! follows from the clock alone.

use crate::scene::{Entry, SceneGpu, OPAQUE};
use crate::{Kind, Pages, Rect, SoftMeasure, WindowService};
use alloc::vec::Vec;
use metallium_draw::{Cmd, CommandList, Images};
use metallium_window_proto::MAGIC_IMAGE;

/// How many there are, how often they move (milliseconds), the size of the dot's picture, and the most entries a scene has.
const COUNT: u64 = 100;
const STEP_MS: u64 = 33;
const DOT: i32 = 24;
const SCENE_ENTRIES: usize = 256;
/// Of those, how many at most go over Magic that windows paint themselves, and how many a small piece of it (a button, a slider) has of its own, as few of the others cross it.
const OVER_WINDOWS: usize = 90;
const FEW: u64 = 7;
/// How long after a session's screen has something on it the particles come.
const SETTLE_MS: u64 = 1500;

/// The Magic a window's list paints itself (where it draws [`MAGIC_IMAGE`]) and the places drawn over it that a particle may not touch: text, symbols, images.
#[derive(Default)]
pub(crate) struct Magic {
    at: Vec<Rect>,
    clear: Vec<Rect>,
}

impl Magic {
    pub(crate) fn of(list: &CommandList, images: &dyn Images) -> Magic {
        let mut m = Magic::default();
        if !list.commands().iter().any(|c| matches!(c, Cmd::BlitScaled { image, .. } if image.0 == MAGIC_IMAGE)) {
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
                        m.at.push(r);
                    }
                }
                Cmd::Label { .. } | Cmd::Text { .. } | Cmd::Mono { .. } | Cmd::Poly { .. } | Cmd::Blit { .. } | Cmd::BlitScaled { .. } if !m.at.is_empty() => {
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

/// A soft white dot, premultiplied: solid in the middle, gone at the rim.
fn dot() -> alloc::vec::Vec<u32> {
    let c = DOT - 1;
    (0..DOT * DOT)
        .map(|i| {
            let (x, y) = (2 * (i % DOT) - c, 2 * (i / DOT) - c);
            let a = (255 * (c * c - x * x - y * y).max(0) / (c * c)) as u32;
            let a = (a * 3 / 2).min(255);
            a << 24 | a << 16 | a << 8 | a
        })
        .collect()
}

impl<P: Pages> WindowService<P> {
    /// Whether Magic may be on the screen: at home, or an app in front whose page is open somewhere.
    fn magic_shows(&self) -> bool {
        if !self.cards.is_empty() && self.home_card().is_none() {
            return false;
        }
        if self.cards.is_empty() && self.wins.iter().any(|w| w.kind != Kind::Wallpaper && !w.magic.at.is_empty() && self.is_shown(w)) {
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

    /// Whether there is anything to put particles on yet: the lock screen at once; a session's screen a moment after its home screen or an app has drawn (not
    /// over the black of a session that is still starting).
    fn settle(&mut self, now_ms: u64) -> bool {
        if self.wins.iter().any(|w| w.kind == Kind::Lock && self.is_shown(w)) {
            self.particles_since = None;
            return true;
        }
        let drawn = self.top_app().is_some_and(|t| self.wins.iter().any(|w| w.id == t && w.frame.is_some())) || self.wins.iter().any(|w| w.kind == Kind::Home && w.frame.is_some() && self.is_shown(w));
        if self.session_locked || !drawn {
            // (recents and the like hide both for a moment: that is no new start)
            if self.session_locked {
                self.particles_since = None;
            }
            return false;
        }
        now_ms.saturating_sub(*self.particles_since.get_or_insert(now_ms)) >= SETTLE_MS
    }

    /// The particles move, if it is their time: a frame is wanted.
    pub(crate) fn animate_particles(&mut self, now_ms: u64) {
        let ready = self.theme.particles() && self.settle(now_ms);
        self.particles_ready = ready;
        if !ready || now_ms < self.particles_rest || now_ms.saturating_sub(self.particles_at) < STEP_MS || !self.magic_shows() {
            return;
        }
        // (how far they have come, across and down: gathered as time goes by, so that a change of speed or direction turns them where they are)
        let far = now_ms.saturating_sub(self.particles_at).min(100) as i64 * self.theme.particle_speed as i64;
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

    /// The dot's picture; `None` when there is no picture to spare, or the GPU refused it (then `ok` is false).
    fn dot_picture(&mut self, gpu: &mut dyn SceneGpu, ok: &mut bool) -> Option<u8> {
        if self.particles_pic.is_none() {
            let id = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, DOT, DOT))?;
            if !gpu.upload(id as u8, (0, 0), DOT, DOT, &dot()) {
                *ok = false;
                return None;
            }
            self.scene_ids[id] = true;
            self.particles_pic = Some(id as u8);
        }
        self.particles_pic
    }

    /// Particle `i` within `field` as it is now: its square and what is left of its strength (a fade, out of 255).
    fn flake(&self, i: u64, field: Rect, largest: i32) -> (Rect, u8) {
        // (numbers of its own for each, the same every frame)
        let r = |k: u64| ((i * 31 + k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33) % 10_000;
        let size = ((6 + r(0) % 13) as i32 * self.screen.0.max(360) / 1080).min(largest).max(3);
        // (the smaller ones are further off: slower and fainter)
        let speed = 12 + (size as u64) * 3 + r(1) % 20;
        // (it sways as it goes: a smooth wave of its own length, made of two half parabolas)
        let period = 3000 + r(3) % 4000;
        let p = ((self.clock + r(4) * period / 10_000) % period * 2000 / period) as i64;
        let (half, sign) = if p < 1000 { (p, 1) } else { (p - 1000, -1) };
        let sway = sign * half * (1000 - half) / 250 * (8 + r(5) % 28) as i64 / 1000;
        // (on its way, round the field's edges and back; it sways across the way)
        let along = |start: u64, way: i64, span: i32| ((start as i64 * span as i64 / 10_000 + way / 100_000 * speed as i64 / 1000).rem_euclid(span.max(1) as i64)) as i32 - size / 2;
        let across = self.theme.particle_direction;
        let x = field.x + along(r(6), self.particles_way.0, field.w) + (sway * sine(across + 6) / 1000) as i32;
        let y = field.y + along(r(2), self.particles_way.1, field.h) + (sway * sine(across) / 1000) as i32;
        (Rect::new(x, y, size, size), (90 + r(7) % 110) as u8)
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
            let (d, fade) = self.flake(i, screen, i32::MAX);
            flakes.push(Entry::faded(Entry::scaled(id, Rect::new(0, 0, DOT, DOT), d, true), fade));
        }
        entries.splice(at..at, flakes);
        ok
    }

    /// The particles over the Magic window `i` paints itself, put after its own entries: `at` is where its list's origin is on the screen, `shows` what of it is
    /// seen, `used` how many such entries the scene has so far. The same particles as over the wallpaper, cut to the window's Magic, none touching what is
    /// written or drawn over it.
    pub(crate) fn window_particles(&mut self, gpu: &mut dyn SceneGpu, i: usize, at: (i32, i32), shows: Rect, used: &mut usize, entries: &mut Vec<[u32; 8]>) -> bool {
        let mut ok = true;
        let w = &self.wins[i];
        if !self.theme.particles() || !self.particles_ready || !self.cards.is_empty() || w.kind == Kind::Wallpaper || w.magic.at.is_empty() {
            return ok;
        }
        let Some(id) = self.dot_picture(gpu, &mut ok) else { return ok };
        let w = &self.wins[i];
        let moved = |r: Rect| Rect::new(r.x + at.0, r.y + at.1, r.w, r.h);
        let clear: Vec<Rect> = w.magic.clear.iter().map(|&r| moved(r)).collect();
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        let mut put = |d: Rect, fade: u8, on: Rect| {
            let part = d.intersect(&on);
            if part.is_empty() || *used >= OVER_WINDOWS || entries.len() >= SCENE_ENTRIES || clear.iter().any(|c| !c.intersect(&d).is_empty()) {
                return;
            }
            // (the part of the dot's picture that the part of the dot is)
            let src = Rect::new((part.x - d.x) * DOT / d.w, (part.y - d.y) * DOT / d.h, (part.w * DOT / d.w).max(1), (part.h * DOT / d.h).max(1));
            entries.push(Entry::faded(Entry::scaled(id, src, part, true), fade));
            *used += 1;
        };
        for &r in &w.magic.at {
            let on = moved(r).intersect(&shows).intersect(&screen);
            if on.is_empty() {
                continue;
            }
            // (few of the screen's particles would cross a small piece: it has some of its own, the same ones every frame)
            if (r.w.max(0) as u64 * r.h.max(0) as u64) * COUNT < (screen.w.max(1) as u64 * screen.h.max(1) as u64) * FEW {
                let first = COUNT + (r.x.unsigned_abs() as u64 + r.y.unsigned_abs() as u64 * 7) % 1000;
                for k in 0..FEW {
                    let (d, fade) = self.flake(first + k, moved(r), (r.h / 3).max(6));
                    put(d, fade, on);
                }
            } else {
                for k in 0..COUNT {
                    let (d, fade) = self.flake(k, screen, i32::MAX);
                    put(d, fade, on);
                }
            }
        }
        ok
    }
}
