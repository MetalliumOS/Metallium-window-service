//! The launch wave (`op::LEAVE_TILE`): as the launcher starts an app its tiles swing out towards the viewer one after another, all hinged on the screen's left
//! edge (a turnstile), and the app comes in once they are gone. The service draws it from the pictures it already has: the home screen is not drawn again.
//!
//! The shell does the same with its action center as it opens an app from there. That one lies over everything: its tiles turn over all that is shown, and
//! the app comes in once the shell has taken the center away.

use crate::particles::SCENE_ENTRIES;
use crate::scene::Entry;
use crate::{Kind, Pages, Rect, SceneGpu, WindowService};
use alloc::vec::Vec;
use metallium_window_proto::op;

/// How long one tile takes to leave, and the longest the wave is kept for an app that does not come.
const LEAVE_MS: u64 = 250;
const GIVE_UP_MS: u64 = 2500;
/// The eye's distance from the screen, in screen widths: farther is less perspective.
const DISTANCE: i32 = 4;
/// The most tiles that leave, and the latest one may start.
const MAX_TILES: usize = 48;
const MAX_DELAY_MS: u64 = 400;
/// The picture of the background that the tiles are cut from is this much smaller than the screen each way (it is all soft).
const BY: i32 = 4;
/// (A place in it, in 64ths of a pixel, has to fit 16 bits of an entry.)
const _: () = assert!(4096 / BY * Entry::FINE <= 0x1_0000);

#[derive(Default)]
pub(crate) struct Wave {
    tiles: Vec<(Rect, u64)>,
    ms: u64,
    last: u64,
    /// The shell's window the tiles are of (its action center); `None`: home's, the launcher's.
    over: Option<u32>,
    /// Every tile has been told: the wave runs.
    going: bool,
    /// The app has been let in (its fade has begun).
    released: bool,
}

impl Wave {
    fn end(&self) -> u64 {
        self.tiles.iter().map(|t| t.1).max().unwrap_or(0) + LEAVE_MS
    }
}

impl<P: Pages> WindowService<P> {
    /// A tile of the wave; `go`: the last one, the wave sets off.
    pub(crate) fn leave_tile(&mut self, rect: Rect, delay: u64, go: bool, over: Option<u32>) {
        // (a wave that has set off is done with: this is the next one)
        if self.wave.as_ref().is_some_and(|w| w.going) {
            self.wave = None;
        }
        let wave = self.wave.get_or_insert_with(Wave::default);
        if wave.tiles.len() < MAX_TILES && !rect.is_empty() {
            wave.tiles.push((rect, delay.min(MAX_DELAY_MS)));
        }
        wave.over = over;
        wave.going = go;
        self.dirty |= go;
    }

    /// Whether the wave is of a window over everything, and so is drawn over everything.
    pub(crate) fn wave_over_all(&self) -> bool {
        self.wave.as_ref().is_some_and(|w| w.going && w.over.is_some())
    }

    /// Whether the window `id` of the shell's is gone from the screen.
    fn wave_source_gone(&self, id: u32) -> bool {
        self.wins.iter().find(|w| w.id == id).is_none_or(|w| w.rect.is_empty())
    }

    /// Whether an app coming in still waits for the tiles to be gone.
    pub(crate) fn wave_holds(&self) -> bool {
        self.wave.as_ref().is_some_and(|w| !w.released)
    }

    /// Move the wave on: whether it still wants frames. `step` is a frame's time at most.
    pub(crate) fn animate_wave(&mut self, now_ms: u64, step: u64) -> bool {
        let Some(mut wave) = self.wave.take_if(|w| w.going) else { return false };
        let dt = if wave.last == 0 { 0 } else { now_ms.saturating_sub(wave.last).min(step) };
        wave.ms += dt;
        wave.last = now_ms.max(1);
        if wave.ms <= wave.end() + step {
            self.dirty = true;
        }
        // (the tiles are gone: the app in front, once it has drawn, fades in as a page asked for does)
        let top = self.top_app();
        // (from the action center: once the shell has taken it away as well)
        let covered = wave.over.is_some_and(|id| !self.wave_source_gone(id));
        if !wave.released && wave.ms >= wave.end() && !covered {
            if let Some(w) = self.wins.iter_mut().find(|w| Some(w.id) == top && w.frame.is_some()) {
                w.slide = Some(crate::Slide { kind: op::TRANSITION_FADE, waiting: false, ms: 0, last: 0, over_black: true });
                wave.released = true;
                // (home goes now, all at once: what an app leaves open shows the wallpaper, and home under it would show there instead)
                for h in self.wins.iter_mut().filter(|w| w.kind == Kind::Home) {
                    (h.veil, h.vstate) = (255, 0);
                }
                self.dirty = true;
            }
        }
        // over once the home screen is out of sight, or if nothing came
        let home_gone = wave.released && !self.wins.iter().any(|w| w.kind == Kind::Home && (self.is_shown(w) || w.veil < 255));
        if home_gone || wave.ms >= GIVE_UP_MS {
            if let Some(id) = self.wave_pic.take() {
                self.scene_ids[id as usize] = false;
                self.scene_frees.push(id);
            }
            self.dirty = true;
            return false;
        }
        self.wave = Some(wave);
        true
    }

    /// The background as it is now, wallpaper and particles, drawn into a picture for the leaving tiles to be cut from: its number.
    fn wave_background(&mut self, gpu: &mut dyn SceneGpu, tiles: usize, ok: &mut bool, used: usize) -> Option<u8> {
        // (only where a window paints the system's wallpaper)
        if !self.wins.iter().any(|w| w.kind == Kind::Wallpaper && w.magic.painted().len() > 0) {
            return None;
        }
        let wall = self.wallpaper_pic(gpu)?;
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        let (w, h) = (screen.w / BY, screen.h / BY);
        let id = match self.wave_pic {
            Some(id) => id,
            None => {
                let id = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, w, h))? as u8;
                self.scene_ids[id as usize] = true;
                self.wave_pic = Some(id);
                id
            }
        };
        let mut entries = alloc::vec![Entry::target(Some(id))];
        entries.push(Entry::scaled_fine(wall.0, self.wallpaper_src(wall, screen), Rect::new(0, 0, w, h), false));
        // (room is left for four entries a tile and what lies over the wave)
        let most = SCENE_ENTRIES.saturating_sub(used + entries.len() + 4 * tiles + 24);
        *ok &= self.wave_particles(gpu, BY, most, &mut entries);
        entries.push(Entry::target(None));
        self.wave_made = entries;
        Some(id)
    }

    /// The entries that draw the wave, to go over the home screen's: each tile's place covered, then what was there (the background and home's strips of it)
    /// turned about the screen's left edge, towards the viewer, until it is seen edge on. One not yet on its way is drawn the same, flat. `false` when the
    /// GPU refused a picture.
    pub(crate) fn wave_entries(&mut self, gpu: &mut dyn SceneGpu, entries: &mut Vec<[u32; 8]>) -> bool {
        let mut ok = true;
        self.wave_drawn = false;
        self.wave_made.clear();
        let Some(wave) = self.wave.as_ref().filter(|w| w.going && self.cards.is_empty()) else { return ok };
        let over = wave.over;
        if over.is_some_and(|id| self.wave_source_gone(id)) {
            return ok;
        }
        let mut turning: Vec<(Rect, u64)> = wave.tiles.iter().map(|&(tile, delay)| (tile, wave.ms.saturating_sub(delay).min(LEAVE_MS))).collect();
        if turning.iter().all(|t| t.1 >= LEAVE_MS) {
            // (all gone: only their places stay black)
            entries.extend(turning.iter().map(|&(tile, _)| Entry::fill(0, tile)));
            return ok;
        }
        let background = self.wave_background(gpu, turning.len(), &mut ok, entries.len());
        self.wave_drawn = background.is_some();
        // (the places first, so that none covers a tile already on its way; then the tiles, the ones nearest the viewer, on the right, last)
        for &(tile, _) in &turning {
            entries.push(Entry::fill(0, tile));
        }
        turning.sort_by_key(|t| t.0.x);
        let (sw, sh) = self.screen;
        for (tile, t) in turning {
            // (holds, then snaps away: the angle grows as the time cubed, to a quarter turn)
            if t >= LEAVE_MS {
                continue;
            }
            let part_of = t as f32 / LEAVE_MS as f32;
            let gone = part_of * part_of * part_of;
            let angle = gone * core::f32::consts::FRAC_PI_2;
            let q = angle * angle;
            let sin = angle * (1.0 - q / 6.0 * (1.0 - q / 20.0 * (1.0 - q / 42.0)));
            let cos = 1.0 - q / 2.0 * (1.0 - q / 12.0 * (1.0 - q / 30.0 * (1.0 - q / 56.0)));
            let turn = ((sin.clamp(0.0, 1.0) * 32767.0) as u32, (cos.clamp(0.0, 1.0) * 32767.0) as u32);
            // (solid all the way, fading only as it goes edge on: see-through tiles over each other read as a smear)
            let fade = (((gone - 0.8).max(0.0) / 0.2) * 255.0) as u8;
            // (the wallpaper first, then home's windows over it, as they are stacked)
            let seen = tile.intersect(&Rect::new(0, 0, sw, sh));
            if let Some(id) = background.filter(|_| !seen.is_empty()) {
                let of = |v: i32| v * Entry::FINE / BY;
                let src = Rect::new(of(seen.x), of(seen.y), of(seen.w), of(seen.h));
                entries.push(Entry::faded(Entry::turned_scaled(id, src, seen, turn, DISTANCE * sw, sh / 2), fade));
            }
            let kinds: &[Kind] = if over.is_some() { &[Kind::Overlay] } else { &[Kind::Wallpaper, Kind::Home] };
            for &kind in kinds {
                for (i, w) in self.wins.iter().enumerate().filter(|(_, w)| w.kind == kind && over.is_none_or(|id| w.id == id)) {
                    let (at, shows, _) = self.scene_place(i);
                    // (what this window has of the tile: a strip of home holds only part of the view it shows in)
                    let Some((_, pw, ph)) = w.scene.pic else { continue };
                    let part = tile.intersect(&shows).intersect(&Rect::new(at.0, at.1, pw, ph));
                    if part.is_empty() {
                        continue;
                    }
                    for (id, ..) in [w.scene.pic, w.scene.content].into_iter().flatten() {
                        let src = Rect::new(part.x - at.0, part.y - at.1, part.w, part.h);
                        entries.push(Entry::faded(Entry::turned(id, src, (part.x, part.y), turn, DISTANCE * sw, sh / 2), fade));
                    }
                }
            }
        }
        ok
    }
}
