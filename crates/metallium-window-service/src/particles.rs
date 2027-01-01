//! Particles drifting up through Magic (the look's `Theme::PARTICLES`). They are drawn straight over the wallpaper, under every window: Magic is where a page lets the
//! wallpaper through, so they show there and nowhere else, never over text or a symbol, and no program draws anything for them. Each is a soft dot whose place
//! follows from the clock alone.

use crate::scene::{Entry, SceneGpu, OPAQUE};
use crate::{Kind, Pages, Rect, WindowService};

/// How many there are, how often they move (milliseconds), the size of the dot's picture, and the most entries a scene has.
const COUNT: u64 = 140;
const STEP_MS: u64 = 33;
const DOT: i32 = 24;
const SCENE_ENTRIES: usize = 256;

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
        let Some(top) = self.top_app() else { return true };
        let Some(client) = self.wins.iter().find(|w| w.id == top).map(|w| w.client) else { return true };
        self.wins.iter().filter(|w| w.id == top || (w.client == client && w.kind == Kind::Popup && self.is_shown(w))).any(|w| w.scene.tiles.iter().any(|&t| t != OPAQUE))
    }

    /// The particles move, if it is their time: a frame is wanted.
    pub(crate) fn animate_particles(&mut self, now_ms: u64) {
        if !self.theme.particles() || now_ms.saturating_sub(self.particles_at) < STEP_MS || !self.magic_shows() {
            return;
        }
        self.particles_at = now_ms;
        // (a frame for them alone does not make the service busy: it still sleeps between its steps)
        self.particles_frame = !self.dirty;
        self.dirty = true;
    }

    /// Whether the frame wanted now is the particles' alone (asked once).
    pub fn take_particles_frame(&mut self) -> bool {
        core::mem::take(&mut self.particles_frame)
    }

    /// The particles put into `entries` at `at`, just over the wallpaper. `false` when the GPU refused the dot's picture.
    pub(crate) fn particle_entries(&mut self, gpu: &mut dyn SceneGpu, at: usize, entries: &mut alloc::vec::Vec<[u32; 8]>) -> bool {
        if !self.theme.particles() {
            return true;
        }
        let id = match self.particles_pic {
            Some(id) => id,
            None => {
                let Some(id) = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, DOT, DOT)) else { return true };
                if !gpu.upload(id as u8, (0, 0), DOT, DOT, &dot()) {
                    return false;
                }
                self.scene_ids[id] = true;
                self.particles_pic = Some(id as u8);
                id as u8
            }
        };
        let (w, h) = (self.screen.0.max(1) as u64, self.screen.1.max(1) as u64);
        let t = self.clock;
        let mut flakes = alloc::vec::Vec::new();
        for i in 0..COUNT.min(SCENE_ENTRIES.saturating_sub(entries.len()) as u64) {
            // (numbers of its own for each, the same every frame)
            let r = |k: u64| ((i * 31 + k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 33) % 10_000;
            let size = (6 + r(0) % 13) as i32 * self.screen.0.max(360) / 1080;
            // (the smaller ones are further off: slower and fainter)
            let speed = 12 + (size as u64) * 3 + r(1) % 20;
            let rise = (t * speed / 1000 + r(2) * (h + 40) / 10_000) % (h + 40);
            // (it sways as it rises: a smooth wave of its own length, made of two half parabolas)
            let period = 3000 + r(3) % 4000;
            let p = ((t + r(4) * period / 10_000) % period * 2000 / period) as i64;
            let (half, sign) = if p < 1000 { (p, 1) } else { (p - 1000, -1) };
            let sway = sign * half * (1000 - half) / 250 * (8 + r(5) % 28) as i64 / 1000;
            let (x, y) = ((r(6) * w / 10_000) as i32 + sway as i32, h as i32 + 20 - rise as i32);
            let fade = (90 + r(7) % 110) as u8;
            flakes.push(Entry::faded(Entry::scaled(id, Rect::new(0, 0, DOT, DOT), Rect::new(x, y, size.max(3), size.max(3)), true), fade));
        }
        entries.splice(at..at, flakes);
        true
    }
}
