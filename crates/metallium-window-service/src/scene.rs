//! The GPU compositor: every window's content is a picture the GPU keeps, drawn by the CPU only where it changed, and each frame is a list (a scene) the GPU draws the whole
//! screen from: for each window, bottom to top, its glass panes (a blur of what is drawn under them so far) and then its picture. Moving a window, sliding a page or pulling
//! a drawer only changes the list. See `docs/gpu-compositor.md`.

use super::*;

/// What the machine does for [`WindowService::compose_scene`]: the GPU's pictures and its frame.
pub trait SceneGpu {
    /// Make picture `id` of `w` x `h` (what it held goes).
    fn make(&mut self, id: u8, w: i32, h: i32) -> bool;
    /// Free picture `id`.
    fn free(&mut self, id: u8);
    /// Put `px` (`w` x `h`, premultiplied 0xAARRGGBB, row after row) into picture `id` with its top left at `at`.
    fn upload(&mut self, id: u8, at: (i32, i32), w: i32, h: i32, px: &[u32]) -> bool;
    /// Draw the frame from `entries` (see [`Entry`]) and get it ready to present. `rects` are the parts of pictures [`Entry::tiles`] entries name (x | y << 16, w | h << 16).
    fn scene(&mut self, entries: &[[u32; 8]], rects: &[[u32; 2]]) -> bool;
}

/// The scene's entries as the display driver reads them (`GPU_SCENE`: 8 words each).
pub enum Entry {}

impl Entry {
    pub fn clear(rgb: u32) -> [u32; 8] {
        [0, rgb, 0, 0, 0, 0, 0, 0]
    }

    /// `r` of the screen filled with `rgb` (a clear entry with a size; one without is the whole screen).
    pub fn fill(rgb: u32, r: Rect) -> [u32; 8] {
        [0, rgb, 0, r.x as u16 as u32 | (r.y as u16 as u32) << 16, r.w as u32 & 0xFFFF | (r.h as u32 & 0xFFFF) << 16, 0, 0, 0]
    }

    /// Picture `id` from `(sx, sy)`, `w` x `h`, at `(x, y)` (which may be off the screen), blended over what is drawn (premultiplied) or replacing it.
    pub fn picture(id: u8, (sx, sy): (i32, i32), (x, y): (i32, i32), (w, h): (i32, i32), blend: bool) -> [u32; 8] {
        [1 | (blend as u32) << 8, id as u32, sx as u32 & 0xFFFF | (sy as u32 & 0xFFFF) << 16, x as u16 as u32 | (y as u16 as u32) << 16, w as u32 & 0xFFFF | (h as u32 & 0xFFFF) << 16, 0, 0, 0]
    }

    /// [`Entry::picture`] (always blended) drawn only where it has something: `rects[first..]`, `opaque` rectangles of opaque pixels (drawn without blending) then `mixed` ones; the
    /// rest of the picture is transparent and costs nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn tiles(id: u8, src: (i32, i32), at: (i32, i32), size: (i32, i32), first: u32, opaque: u32, mixed: u32) -> [u32; 8] {
        let mut e = Self::picture(id, src, at, size, true);
        e[0] = 3 | 1 << 8;
        e[5] = first;
        e[6] = opaque;
        e[7] = mixed;
        e
    }

    /// [`Entry::picture`] drawn scaled (filtered) onto `dest`, which may be partly off the screen.
    /// `e` faded by `fade` (out of 255, 0 not at all; the first word's top byte): the GPU scales the picture's pixels by what is left.
    pub fn faded(mut e: [u32; 8], fade: u8) -> [u32; 8] {
        e[0] = e[0] & 0x00FF_FFFF | (fade as u32) << 24;
        e
    }

    pub fn scaled(id: u8, src: Rect, dest: Rect, blend: bool) -> [u32; 8] {
        let mut e = Self::picture(id, (src.x, src.y), (dest.x, dest.y), (src.w, src.h), blend);
        e[0] |= 1 << 16;
        e[5] = dest.w as u32 & 0xFFFF | (dest.h as u32 & 0xFFFF) << 16;
        e
    }

    /// [`scaled`](Self::scaled) with `src` given in [`FINE`](Self::FINE)ths of a pixel: a small picture stretched far lines up with itself wherever a part of it is shown.
    pub fn scaled_fine(id: u8, src: Rect, dest: Rect, blend: bool) -> [u32; 8] {
        let mut e = Self::scaled(id, src, dest, blend);
        e[0] |= 1 << 17;
        e
    }
    /// The steps a pixel has in [`scaled_fine`](Self::scaled_fine).
    pub const FINE: i32 = 64;

    /// The part `src` of picture `id`, lying flat at `(x, y)` of the screen, turned towards the viewer about the screen's left edge: `(sin, cos)` of the angle in
    /// 32767ths, seen from `dist` pixels away, the eye level with row `cy`.
    pub fn turned(id: u8, src: Rect, (x, y): (i32, i32), (sin, cos): (u32, u32), dist: i32, cy: i32) -> [u32; 8] {
        let mut e = Self::picture(id, (src.x, src.y), (x, y), (src.w, src.h), true);
        e[0] = 4 | 1 << 8;
        e[5] = sin | cos << 16;
        e[6] = dist as u32 & 0xFFFF | (cy as u32) << 16;
        e
    }

    /// From this entry on the scene is drawn into picture `id`, or (`None`) on the screen again. Only clears and pictures may be drawn into a picture.
    pub fn target(id: Option<u8>) -> [u32; 8] {
        let mut e = [0; 8];
        (e[0], e[1]) = (5, id.map_or(u32::MAX, u32::from));
        e
    }

    /// [`turned`](Self::turned) with the part of the picture stretched to lie flat over `flat`: `src` is in [`FINE`](Self::FINE)ths of a pixel.
    pub fn turned_scaled(id: u8, src: Rect, flat: Rect, turn: (u32, u32), dist: i32, cy: i32) -> [u32; 8] {
        let mut e = Self::turned(id, src, (flat.x, flat.y), turn, dist, cy);
        e[0] |= 1 << 17;
        e[7] = flat.w as u32 & 0xFFFF | (flat.h as u32 & 0xFFFF) << 16;
        e
    }

    /// A glass pane over `r` (blur, tint, corner radius, rim).
    pub fn glass(r: Rect, g: &GlassSpec) -> [u32; 8] {
        let k = g.blur as u32 | (g.radius as u32 & 0xFF) << 8 | (g.edge as u32 & 0xFF) << 16 | (g.refract as i8 as u8 as u32) << 24;
        [2, k, g.tint & 0xFF_FFFF | (g.tint_alpha as u32) << 24, r.x as u16 as u32 | (r.y as u16 as u32) << 16, r.w as u32 & 0xFFFF | (r.h as u32 & 0xFFFF) << 16, 0, 0, 0]
    }
}

/// How many pictures the GPU holds for windows (`GPU_PICTURE` ids 0 to 62).
pub const SCENE_PICS: usize = 63;

/// The side of the squares a picture's emptiness is kept for.
pub const TILE: i32 = 64;
/// The most rows of a picture drawn again at once (a whole number of tiles).
const STRIP: i32 = 8 * TILE;
/// Picture ids kept free for the windows' own pictures: a content picture is made only while more than these are left.
const SPARE_IDS: usize = 16;
/// Pixels a frame draws of pictures that do not show yet (about 6 ms on the phone).
const AHEAD_PX: i64 = 96_000;
/// A tile with nothing in it, one with see-through pixels, one whose pixels are all opaque.
const EMPTY: u8 = 0;
/// How many tiles `v` pixels take.
fn tiles_in(v: i32) -> i32 {
    (v + TILE - 1) / TILE
}
const MIXED: u8 = 1;
pub(crate) const OPAQUE: u8 = 2;

/// A window's picture on the GPU: its id and size, and what of it is old (in the window's own coordinates; `None`: all of it).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScenePic {
    pub(crate) pic: Option<(u8, i32, i32)>,
    pub(crate) old: Option<Vec<Rect>>,
    /// Per [`TILE`] square of the picture, row after row: [`EMPTY`], [`MIXED`] or [`OPAQUE`] (empty until the whole picture was drawn once).
    pub(crate) tiles: Vec<u8>,
    /// The content's own picture (text, symbols, images: what fades in a recents card), the same size, drawn over the other one and faded by the GPU; and its tiles.
    pub(crate) content: Option<(u8, i32, i32)>,
    pub(crate) ctiles: Vec<u8>,
    /// No content picture could be made (no id or no room): the content is in the base picture.
    pub(crate) no_content: bool,
}

/// Whether every tile of `r` (in a picture `cols` tiles wide) is empty.
fn tiles_empty(tiles: &[u8], r: Rect, cols: i32) -> bool {
    ((r.y / TILE)..(r.bottom() + TILE - 1) / TILE).all(|ty| ((r.x / TILE)..(r.right() + TILE - 1) / TILE).all(|tx| tiles.get((ty * cols + tx) as usize).is_none_or(|&v| v == EMPTY)))
}

/// Each tile of `r` (whole tiles of a picture `cols` tiles wide, or reaching its edge) in `tiles`: empty, opaque or neither, from its premultiplied pixels `px`.
fn classify(px: &[u32], r: Rect, tiles: &mut [u8], cols: i32) {
    for ty in (r.y / TILE)..(r.bottom() + TILE - 1) / TILE {
        for tx in (r.x / TILE)..(r.right() + TILE - 1) / TILE {
            let t = Rect::new(tx * TILE, ty * TILE, TILE, TILE).intersect(&r);
            let (mut any, mut all) = (false, true);
            for y in t.y..t.bottom() {
                let row = ((y - r.y) * r.w + (t.x - r.x)) as usize;
                for &p in &px[row..row + t.w as usize] {
                    let a = p >> 24;
                    any |= a != 0;
                    all &= a == 0xFF;
                }
            }
            if let Some(v) = tiles.get_mut((ty * cols + tx) as usize) {
                *v = if !any { EMPTY } else if all { OPAQUE } else { MIXED };
            }
        }
    }
}

/// How much white lies over the wallpaper in Magic letters (of 255).
const MAGIC_VEIL: u32 = 115;

impl<P: Pages> WindowService<P> {
    /// Where window `i` shows on the screen in a scene: its picture's place (the window's (0, 0)), the part of the screen it shows, and the size its picture needs.
    pub(crate) fn scene_place(&self, i: usize) -> ((i32, i32), Rect, (i32, i32)) {
        let (sw, sh) = self.screen;
        let screen = Rect::new(0, 0, sw, sh);
        let w = &self.wins[i];
        // (a page of the pager is placed by its shift while the pages slide; at rest it is an ordinary window, and the pages not shown have no size)
        if let (Some((_, home)), Some(dx)) = (w.page, w.page_shift) {
            let at = (home.x + dx, home.y);
            return (at, Rect::new(at.0, at.1, home.w, home.h).intersect(&screen), (home.w, home.h));
        }
        let size = match w.layer_rect {
            Some(l) => (l.w, l.h),
            // (a window wholly off the screen has nothing to draw: its rectangle is clipped to nothing while its origin is far away, and the difference was a picture of
            // 20000 x 20000 that took the service down)
            None if w.rect.is_empty() => (0, 0),
            // (a window placed by its client keeps its whole picture while it is partly off the screen: cut to what shows, a sheet coming up from below had a new
            // size at every step, and was drawn whole again each time)
            None => match w.asked.filter(|a| !a.is_empty()) {
                Some(a) => (a.w, a.h),
                None => {
                    let o = w.origin();
                    (w.rect.right() - o.0, w.rect.bottom() - o.1)
                }
            },
        };
        // (no picture larger than twice the screen either way, nor than the GPU takes, whatever a client asks)
        let size = (size.0.min(2 * sw).min(MAX_PICTURE), size.1.min(2 * sh).min(MAX_PICTURE));
        // (a sliding layer is drawn at its rectangle, from its picture's top left; anything else from where its coordinates start)
        let at = if w.layer_slide && w.layer_rect.is_some() { (w.rect.x, w.rect.y) } else { w.origin() };
        let shows = if w.layer_slide { Rect::new(at.0, at.1, size.0, size.1).intersect(&w.rect) } else { w.rect };
        (at, shows.intersect(&screen), size)
    }

    /// Draw a frame (see the module): the windows' pictures brought up to date, then the scene, the whole screen. `false` when `gpu` refused something (the caller then
    /// gives the GPU up, calls [`scene_lost`](Self::scene_lost) and draws with [`SoftScene`](crate::SoftScene) from then on).
    pub fn compose_scene(&mut self, gpu: &mut dyn SceneGpu) -> bool {
        self.dirty = false;
        for id in core::mem::take(&mut self.scene_frees) {
            gpu.free(id);
        }
        let order = self.draw_order();
        let mut ok = self.scene_surfaces(gpu);
        // (where in `entries` each window's go, and how far it has faded out as it opens or closes: applied to its entries below)
        let mut veils: Vec<(usize, u8)> = Vec::new();
        let mut entries: Vec<[u32; 8]> = alloc::vec![Entry::clear(0)];
        let mut rects: Vec<[u32; 2]> = Vec::new();
        // (pixels this frame may still draw of pictures that do not show yet: a piece of a scrolling part near the screen is drawn a little each frame)
        let mut ahead = AHEAD_PX;
        // (the shadows found on the way: where in `entries` each goes (under its pane), the pane, its radius, the shadow, and the window's scale in thousandths)
        let mut shadows: Vec<(usize, Rect, u8, ShadowSpec, i32)> = Vec::new();
        // the home screen's card in recents: the system's glass with the card's corners and shadow, over the wallpaper and under the home screen's windows
        let mut home_glass = self.home_card();
        let mut waved = false;
        // (black over an app fading up: put in after the app and what lies on it)
        let mut black: Option<(u32, u8)> = None;
        let (bw, bh) = self.screen;
        let over = move |left: u8| Entry::faded(Entry::fill(0, Rect::new(0, 0, bw, bh)), 255 - left);
        // (where the particles go: over the wallpaper, under what comes after it)
        let (mut walled, mut over_wall) = (false, None::<usize>);
        for &i in &order {
            if self.wins[i].kind == Kind::Wallpaper {
                walled = true;
            } else if walled && over_wall.is_none() {
                over_wall = Some(entries.len());
            }
            if let Some((app, left)) = black {
                if self.app_under(&self.wins[i]).map_or(true, |a| a.id != app) {
                    entries.push(over(left));
                    black = None;
                }
            }
            black = self.black_over(i).or(black);
            // (the launch wave goes over home, under whatever is over home)
            if !waved && !self.wave_over_all() && !matches!(self.wins[i].kind, Kind::Wallpaper | Kind::Home) {
                ok &= self.wave_entries(gpu, &mut entries);
                waved = true;
            }
            // (the opening and closing fade and the client's own, together: what is left of one, scaled by what is left of the other)
            // a page on its way in: black (a page's own colour) where it has not reached yet, not the wallpaper under it
            let (dx, dy) = self.slide_offset(i);
            if self.wins[i].kind == Kind::App && (dx, dy) != (0, 0) && (!self.fading(i) || self.black_over(i).is_some()) {
                let (sw, sh) = self.screen;
                let bare = if dx > 0 { Rect::new(0, 0, dx, sh) } else if dx < 0 { Rect::new(sw + dx, 0, -dx, sh) } else { Rect::new(0, 0, sw, dy) };
                entries.push(Entry::fill(0, bare));
            }
            // (a page fading in does so over what was there)
            let coming = self.slide_fade(i);
            let w = &self.wins[i];
            let veil = if animated(w.kind) { w.veil as u32 } else if self.cards.is_empty() && self.anim_at != 0 { self.app_under(w).map_or(0, |a| a.veil as u32) } else { 0 };
            // (eased: the fade starts and ends gently)
            let anim = veil * veil * (765 - 2 * veil) / (255 * 255);
            let own = self.wins[i].fade as u32;
            veils.push((entries.len(), ((255 - (255 - anim) * (255 - own) / 255) as u8).max(coming)));
            if self.wins[i].kind != Kind::Wallpaper {
                if let Some((r, radius)) = home_glass.take() {
                    let mut spec = self.theme.glass(0);
                    spec.radius = radius;
                    shadows.push((entries.len(), r, radius, CARD_SHADOW, 1000));
                    entries.push(Entry::glass(r, &spec));
                }
            }
            let (at, shows, size) = self.scene_place(i);
            // (a pulled page's parts that scroll go down with it; what of them is above where the page begins, the refresh bar, stays)
            let under = self.app_under(&self.wins[i]).map_or((0, 0), |a| a.pull);
            let dy = if self.cards.is_empty() && self.wins[i].layer_rect.is_some() && self.wins[i].rect.y >= under.0 { dy + under.1 } else { dy };
            let (at, shows) = ((at.0 + dx, at.1 + dy), Rect::new(shows.x + dx, shows.y + dy, shows.w, shows.h).intersect(&Rect::new(0, 0, self.screen.0, self.screen.1)));
            if size.0 <= 0 || size.1 <= 0 || self.wins[i].frame.is_none() {
                continue;
            }
            // (a picture none of which shows (a layer moved off the screen) is drawn only as far as `ahead` goes; what is left waits for the next frames)
            let hidden = self.wins[i].layer_rect.is_some() && Rect::new(at.0, at.1, size.0, size.1).intersect(&shows).is_empty();
            ok &= self.scene_picture(i, size, gpu, hidden.then_some(&mut ahead));
            let w = &self.wins[i];
            let card = self.card_of(w);
            // a home screen window in recents' home card: only what of it is on the screen (`shows`; a closed drawer keeps its picture but shows nothing, a sliding one
            // shows its upper part), fitted into the card as the screen is
            if let Some(hc) = self.home_card().filter(|_| w.scale.is_none() && self.in_home_card(w, at, size).is_some()).map(|h| h.0) {
                let (sw, sh) = (self.screen.0.max(1), self.screen.1.max(1));
                // (each edge mapped, so that windows that meet still meet in the card)
                let map = |r: Rect| {
                    let (x0, y0) = (hc.x + r.x * hc.w / sw, hc.y + r.y * hc.h / sh);
                    Rect::new(x0, y0, (hc.x + r.right() * hc.w / sw - x0).max(1), (hc.y + r.bottom() * hc.h / sh - y0).max(1))
                };
                if shows.is_empty() {
                    continue;
                }
                for (pane, (gr, spec)) in w.glass.iter().enumerate().filter_map(|(k, g)| g.map(|g| (k, g))) {
                    let on = Rect::new(gr.x + at.0, gr.y + at.1, gr.w, gr.h).intersect(&shows);
                    if on.w < 8 || on.h < 8 || spec.blur < 3 {
                        continue;
                    }
                    let r = map(on);
                    let mut spec = spec;
                    spec.radius = (spec.radius as i32 * hc.w / sw).clamp(0, 255) as _;
                    if let Some(sh) = w.shadow[pane] {
                        shadows.push((entries.len(), r, spec.radius, sh, (hc.w * 1000 / sw).clamp(1, 4000)));
                    }
                    entries.push(Entry::glass(r, &spec));
                }
                let on = map(shows);
                self.magic_entries(gpu, i, &|r| map(Rect::new(r.x + at.0, r.y + at.1, r.w, r.h)), on, &mut entries);
                ok &= self.window_particles(gpu, i, at, shows, Some((hc, Rect::new(0, 0, sw, sh))), &mut entries);
                let w = &self.wins[i];
                if let Some((id, pw, ph)) = w.scene.pic {
                    let src = Rect::new(shows.x - at.0, shows.y - at.1, shows.w, shows.h).intersect(&Rect::new(0, 0, pw, ph));
                    if !src.is_empty() {
                        let d = map(Rect::new(src.x + at.0, src.y + at.1, src.w, src.h));
                        entries.push(Entry::scaled(id, src, d, blended(w)));
                        if let Some((cid, _, _)) = w.scene.content {
                            entries.push(Entry::faded(Entry::scaled(cid, src, d, true), w.text_fade));
                        }
                    }
                }
                continue;
            }
            // an app's part that scrolls (a layer over its app window), in the app's card: only what of it shows, fitted into the card as the app window is
            if let (Some((card, _, pr)), true) = (self.popup_card_of(w), w.layer_rect.is_some() && w.scale.is_none()) {
                ok &= self.window_particles(gpu, i, at, shows, Some((card, pr)), &mut entries);
                let w = &self.wins[i];
                if let (Some((id, pw, ph)), false) = (w.scene.pic, shows.is_empty()) {
                    let src = Rect::new(shows.x - at.0, shows.y - at.1, shows.w, shows.h).intersect(&Rect::new(0, 0, pw, ph));
                    if !src.is_empty() {
                        let d = Self::cover_in_card(Rect::new(src.x + at.0, src.y + at.1, src.w, src.h), card, pr);
                        entries.push(Entry::scaled(id, src, d, true));
                        if let Some((cid, _, _)) = w.scene.content {
                            entries.push(Entry::faded(Entry::scaled(cid, src, d, true), w.text_fade));
                        }
                    }
                }
                continue;
            }
            // (one the launcher scales itself, the overview's pages: its scaled place fitted into the home card)
            if let Some(d) = card.map(|c| c.0).or_else(|| self.in_home_card(w, at, size)).or_else(|| self.popup_in_card(w, at, size)).or(w.scale) {
                // fitted into `d`: the glass panes and the whole picture, scaled (a recents card: with the card's corners and the panel shadow)
                let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
                let (kx, ky) = (|v: i32| v * d.w / size.0, |v: i32| v * d.h / size.1);
                for (pane, (gr, spec)) in w.glass.iter().enumerate().filter_map(|(k, g)| g.map(|g| (k, g))) {
                    let r = Rect::new(d.x + kx(gr.x), d.y + ky(gr.y), kx(gr.w), ky(gr.h));
                    if r.intersect(&screen).is_empty() || r.w < 8 || r.h < 8 || spec.blur < 3 {
                        continue;
                    }
                    let mut spec = spec;
                    if let Some((_, radius, _)) = card {
                        spec.radius = radius;
                        shadows.push((entries.len(), r, radius, CARD_SHADOW, 1000));
                        entries.push(Entry::glass(r, &spec));
                        continue;
                    }
                    if let Some(sh) = w.shadow[pane] {
                        shadows.push((entries.len(), r, spec.radius, sh, (d.w * 1000 / size.0.max(1)).clamp(1, 4000)));
                    }
                    spec.radius = kx(spec.radius as i32).clamp(0, 255) as _;
                    entries.push(Entry::glass(r, &spec));
                }
                // (an app's card has the wallpaper in it: the app's page is open where it shows Magic, and in recents the screen's own wallpaper is not drawn)
                if card.is_some() && w.kind == Kind::App && !d.intersect(&screen).is_empty() {
                    if let Some((wid, ww, wh)) = self.wallpaper_pic(gpu) {
                        entries.push(Entry::scaled(wid, Rect::new(0, 0, ww, wh), d, false));
                        // (and the particles over it, as over the screen's)
                        ok &= self.card_particles(gpu, d, &mut entries);
                    }
                }
                let w = &self.wins[i];
                // (its surface, fitted in with it)
                if let Some((sid, sr)) = w.surface.as_ref().and_then(|s| s.pic.map(|p| (p, s))) {
                    let r = Rect::new(d.x + kx(sr.dest.x), d.y + ky(sr.dest.y), kx(sr.dest.w), ky(sr.dest.h));
                    if !r.intersect(&screen).is_empty() && r.w > 0 && r.h > 0 {
                        entries.push(Entry::scaled(sid, Rect::new(0, 0, sr.size.0, sr.size.1), r, false));
                    }
                }
                self.magic_entries(gpu, i, &|r| Rect::new(d.x + r.x * d.w / size.0.max(1), d.y + r.y * d.h / size.1.max(1), r.w * d.w / size.0.max(1), r.h * d.h / size.1.max(1)), d, &mut entries);
                // (an app in its card, and a window its client has fitted somewhere (the letters' grid as it opens), keep the particles of their Magic)
                let w = &self.wins[i];
                if (card.is_some() && w.kind == Kind::App) || (card.is_none() && w.scale.is_some()) {
                    let from = Rect::new(at.0, at.1, size.0, size.1);
                    ok &= self.window_particles(gpu, i, at, shows, Some((d, from)), &mut entries);
                }
                let w = &self.wins[i];
                if let (Some((id, pw, ph)), false) = (w.scene.pic, d.intersect(&screen).is_empty()) {
                    entries.push(Entry::scaled(id, Rect::new(0, 0, pw, ph), d, blended(w)));
                    if let Some((cid, _, _)) = w.scene.content {
                        entries.push(Entry::faded(Entry::scaled(cid, Rect::new(0, 0, pw, ph), d, true), w.text_fade));
                    }
                }
                continue;
            }
            for (pane, (gr, spec)) in w.glass.iter().enumerate().filter_map(|(k, g)| g.as_ref().map(|g| (k, g))) {
                // (a pane shows only where its window does: a shade pulled part of the way is glass down to its finger, not over the whole screen; but not cut at the screen's
                // edges, which the GPU keeps it inside while shaping it by its whole rectangle: a folder sliding off the screen with its page keeps its corners where they are,
                // it does not get new ones at the screen's edge)
                let (sw, sh) = self.screen;
                let far = 1 << 14;
                let (l, t) = (if shows.x <= 0 { -far } else { shows.x }, if shows.y <= 0 { -far } else { shows.y });
                let (rt, b) = (if shows.right() >= sw { far } else { shows.right() }, if shows.bottom() >= sh { far } else { shows.bottom() });
                let mut r = Rect::new(gr.x + at.0, gr.y + at.1, gr.w, gr.h).intersect(&Rect::new(l, t, rt - l, b - t));
                if r.intersect(&Rect::new(0, 0, sw, sh)).is_empty() || spec.blur < 3 {
                    continue;
                }
                let mut spec = *spec;
                // a rounded layer: a sliding one has all its corners rounded; one that grows from the top of the screen its lower edge, while it ends above the screen's bottom
                // (the pane then reaches as far above the screen as it is round, so that only the lower corners show)
                let round = w.layer_round.min(255);
                if round > 0 && w.layer_rect.is_some() {
                    if w.layer_slide {
                        spec.radius = spec.radius.max(round as _);
                    } else if r.bottom() < self.screen.1 && r.y <= 0 {
                        spec.radius = round as _;
                        r = Rect::new(r.x, r.y - round, r.w, r.h + round);
                    }
                }
                if let Some(sh) = w.shadow[pane] {
                    shadows.push((entries.len(), r, spec.radius, sh, 1000));
                }
                entries.push(Entry::glass(r, &spec));
            }
            if self.wins[i].magic_under {
                if let Some(pic) = self.wallpaper_pic(gpu) {
                    let on = shows.intersect(&Rect::new(at.0, at.1, size.0, size.1)).intersect(&Rect::new(0, 0, bw, bh));
                    if !on.is_empty() {
                        entries.push(self.wallpaper_entry(pic, on));
                    }
                }
            }
            // (and where it paints Magic itself; a pulled page's has moved down with it)
            let pull = if self.wins[i].kind == Kind::App { self.wins[i].pull } else { (0, 0) };
            self.magic_entries(gpu, i, &|r| Rect::new(r.x + at.0, r.y + at.1 + if r.y >= pull.0 { pull.1 } else { 0 }, r.w, r.h), shows, &mut entries);
            ok &= self.window_particles(gpu, i, at, shows, None, &mut entries);
            let w = &self.wins[i];
            // its surface: over the glass, under what its list draws
            if let Some((sid, sr)) = w.surface.as_ref().and_then(|s| s.pic.map(|p| (p, s))) {
                let r = Rect::new(sr.dest.x + at.0, sr.dest.y + at.1, sr.dest.w, sr.dest.h);
                if !r.intersect(&shows).is_empty() && r.w > 0 && r.h > 0 {
                    entries.push(Entry::scaled(sid, Rect::new(0, 0, sr.size.0, sr.size.1), r, false));
                }
            }
            if let Some((id, pw, ph)) = w.scene.pic {
                let whole = Rect::new(shows.x - at.0, shows.y - at.1, shows.w, shows.h).intersect(&Rect::new(0, 0, pw, ph));
                let blend = blended(w);
                // (a pulled page: what is above where it begins where it is, the rest that much lower, black between)
                let (top, by) = if w.kind == Kind::App { w.pull } else { (0, 0) };
                let pieces = if by > 0 {
                    entries.push(Entry::fill(0, Rect::new(at.0, at.1 + top, pw, by).intersect(&shows)));
                    [(whole.intersect(&Rect::new(0, 0, pw, top)), 0), (whole.intersect(&Rect::new(0, top, pw, (ph - top - by).max(0))), by)]
                } else {
                    [(whole, 0), (Rect::new(0, 0, 0, 0), 0)]
                };
                for (src, down) in pieces {
                    if src.is_empty() {
                    } else if blend && w.scene.tiles.len() == (tiles_in(pw) * tiles_in(ph)) as usize {
                        // only the tiles with something in them: opaque ones then the others (each kind as rectangles, a row's neighbours joined, rows that match joined)
                        let first = rects.len() as u32;
                        let o = tile_rects(&w.scene.tiles, pw, ph, src, OPAQUE, &mut rects);
                        let m = tile_rects(&w.scene.tiles, pw, ph, src, MIXED, &mut rects);
                        if o + m > 0 {
                            entries.push(Entry::tiles(id, (src.x, src.y), (src.x + at.0, src.y + at.1 + down), (src.w, src.h), first, o, m));
                        }
                    } else {
                        entries.push(Entry::picture(id, (src.x, src.y), (src.x + at.0, src.y + at.1 + down), (src.w, src.h), blend));
                    }
                    // its content over it: only the tiles with something in them, or (faded) the whole part, which the GPU fades
                    if let (Some((cid, _, _)), false) = (w.scene.content, src.is_empty()) {
                        if w.text_fade == 0 && w.scene.ctiles.len() == (tiles_in(pw) * tiles_in(ph)) as usize {
                            let first = rects.len() as u32;
                            let o = tile_rects(&w.scene.ctiles, pw, ph, src, OPAQUE, &mut rects);
                            let m = tile_rects(&w.scene.ctiles, pw, ph, src, MIXED, &mut rects);
                            if o + m > 0 {
                                entries.push(Entry::tiles(cid, (src.x, src.y), (src.x + at.0, src.y + at.1 + down), (src.w, src.h), first, o, m));
                            }
                        } else {
                            entries.push(Entry::faded(Entry::picture(cid, (src.x, src.y), (src.x + at.0, src.y + at.1 + down), (src.w, src.h), true), w.text_fade));
                        }
                    }
                }
            }
        }
        if let Some((_, left)) = black {
            entries.push(over(left));
        }
        if !waved {
            ok &= self.wave_entries(gpu, &mut entries);
        }
        // windows opening or closing: their pictures and glass faded by how far they have (a picture's pixels scaled, a pane's tint, blur and rim)
        let veil_at = |idx: usize| veils.iter().rev().find(|v| v.0 <= idx).map_or(0, |v| v.1);
        for (idx, e) in entries.iter_mut().enumerate() {
            let v = veil_at(idx) as u32;
            if v == 0 {
                continue;
            }
            match e[0] & 0xFF {
                1 | 3 => {
                    if e[0] & 0xFF == 3 {
                        // (only its tiles: the whole picture instead, which the GPU can fade)
                        e[0] = e[0] & !0xFF | 1;
                        e[5] = 0;
                        e[6] = 0;
                        e[7] = 0;
                    }
                    let keep = (255 - (e[0] >> 24)) * (255 - v) / 255;
                    *e = Entry::faded(*e, (255 - keep) as u8);
                }
                2 => {
                    let keep = 255 - v;
                    let (blur, radius, edge, refract) = (e[1] & 0xFF, (e[1] >> 8) & 0xFF, (e[1] >> 16) & 0xFF, (e[1] >> 24) as u8 as i8 as i32);
                    let blur = (blur * keep / 255).max(3);
                    e[1] = blur | radius << 8 | (edge * keep / 255) << 16 | ((refract * keep as i32 / 255) as i8 as u8 as u32) << 24;
                    e[2] = e[2] & 0xFF_FFFF | ((e[2] >> 24) * keep / 255) << 24;
                }
                _ => {}
            }
        }
        // the shadows put in under their panes, the last first so that the places found stay right
        for &(at, r, radius, sh, k) in shadows.iter().rev() {
            let mut pieces = Vec::new();
            ok &= self.shadow_pieces(gpu, r, radius, sh, k, &mut pieces);
            let v = veil_at(at) as u32;
            if v > 0 {
                for p in pieces.iter_mut() {
                    let keep = (255 - (p[0] >> 24)) * (255 - v) / 255;
                    *p = Entry::faded(*p, (255 - keep) as u8);
                }
            }
            entries.splice(at..at, pieces);
        }
        // (while tiles leave, each has the particles in its own picture of the background, and nothing else of the screen shows them)
        if walled && !core::mem::take(&mut self.wave_drawn) {
            ok &= self.particle_entries(gpu, over_wall.unwrap_or(entries.len()), &mut entries);
        }
        entries.splice(0..0, core::mem::take(&mut self.wave_made));
        ok &= gpu.scene(&entries, &rects);
        self.stats.frames += 1;
        let mut told: Vec<(u32, u8)> = Vec::new();
        for w in self.wins.iter_mut().filter(|w| w.frame_wanted) {
            w.frame_wanted = false;
            told.push((w.client, w.num));
        }
        for (c, n) in told {
            self.push_event(c, Event::FrameDone { window: n });
        }
        ok
    }

    /// The surfaces shown since the last frame given to the GPU: each a picture of its own (made the first time), its pixels sent whole. A surface no picture could be
    /// made for is not shown (no failure: the windows' own pictures come first).
    fn scene_surfaces(&mut self, gpu: &mut dyn SceneGpu) -> bool {
        let mut ok = true;
        for i in 0..self.wins.len() {
            let Some((size, pic)) = self.wins[i].surface.as_ref().filter(|s| s.fresh && !s.shown.is_empty()).map(|s| (s.size, s.pic)) else { continue };
            let id = match pic {
                Some(p) => p,
                None => {
                    let spare = self.scene_ids.iter().filter(|u| !**u).count() > 1;
                    let Some(p) = self.scene_ids.iter().position(|u| !u).filter(|&p| spare && gpu.make(p as u8, size.0, size.1)) else { continue };
                    self.scene_ids[p] = true;
                    if let Some(s) = self.wins[i].surface.as_mut() {
                        s.pic = Some(p as u8);
                    }
                    p as u8
                }
            };
            if let Some(s) = self.wins[i].surface.as_mut() {
                s.fresh = false;
                ok &= gpu.upload(id, (0, 0), size.0, size.1, &s.shown);
            }
        }
        ok
    }

    /// Window `i`'s picture made (or made again at a new size) and what is old of it drawn and sent; for a window whose content may fade (see
    /// [`fades_on_gpu`](Self::fades_on_gpu)) its content's picture too, which the GPU fades.
    fn scene_picture(&mut self, i: usize, size: (i32, i32), gpu: &mut dyn SceneGpu, mut ahead: Option<&mut i64>) -> bool {
        let fits = self.wins[i].scene.pic.is_some_and(|(_, w, h)| (w, h) == size);
        if !fits {
            let old = core::mem::take(&mut self.wins[i].scene);
            for (id, _, _) in [old.pic, old.content].into_iter().flatten() {
                gpu.free(id);
                self.scene_ids[id as usize] = false;
            }
            // (no id or no room: the content pictures give theirs back first, those windows' content going back into their own pictures)
            let mut made = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, size.0, size.1));
            if made.is_none() && self.drop_content_pictures(gpu) {
                made = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, size.0, size.1));
            }
            // (still none: the windows that are not shown give theirs back, the apps left longest ago first, one at a time until this one fits)
            while made.is_none() && self.drop_hidden_picture(gpu, i) {
                made = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, size.0, size.1));
            }
            let Some(id) = made else { return false };
            self.scene_ids[id] = true;
            let (tx, ty) = (tiles_in(size.0), tiles_in(size.1));
            self.wins[i].scene = ScenePic { pic: Some((id as u8, size.0, size.1)), tiles: alloc::vec![EMPTY; (tx * ty) as usize], ..ScenePic::default() };
        }
        // the content's own picture: made when the base's is (a window drawn whole again); none to be had (no id, no room on the GPU) is no failure: the content is
        // then in the base picture, faded by drawing it again (`text_fade`)
        if self.wins[i].scene.content.is_none() && !self.wins[i].scene.no_content && self.fades_on_gpu(&self.wins[i]) {
            // (only while ids are to spare: the windows' own pictures come first)
            let spare = self.scene_ids.iter().filter(|u| !**u).count() > SPARE_IDS;
            let made = self.scene_ids.iter().position(|u| !u).filter(|&id| spare && gpu.make(id as u8, size.0, size.1));
            match made {
                Some(id) => {
                    self.scene_ids[id] = true;
                    let n = self.wins[i].scene.tiles.len();
                    let sp = &mut self.wins[i].scene;
                    sp.content = Some((id as u8, size.0, size.1));
                    sp.ctiles = alloc::vec![EMPTY; n];
                }
                None => self.wins[i].scene.no_content = true,
            }
            // (all of it again: what the base holds changes)
            self.wins[i].scene.old = None;
        }
        let Some((id, pw, ph)) = self.wins[i].scene.pic else { return false };
        let content = self.wins[i].scene.content.map(|c| c.0);
        let whole = Rect::new(0, 0, pw, ph);
        // (what is drawn again is whole tiles, so that each one's emptiness is known again)
        let to_tiles = |r: Rect| {
            let (x0, y0) = (r.x.div_euclid(TILE) * TILE, r.y.div_euclid(TILE) * TILE);
            let (x1, y1) = ((r.right() + TILE - 1).div_euclid(TILE) * TILE, (r.bottom() + TILE - 1).div_euclid(TILE) * TILE);
            Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(&whole)
        };
        // (drawn whole: a new picture, whose memory holds whatever was there before, so nothing of it may be left out)
        let fresh = self.wins[i].scene.old.is_none();
        let old: Vec<Rect> = match self.wins[i].scene.old.take() {
            None => alloc::vec![whole],
            Some(v) => v.into_iter().map(|r| to_tiles(r.intersect(&whole))).filter(|r| !r.is_empty()).collect(),
        };
        let cols = tiles_in(pw);
        self.wins[i].scene.old = Some(Vec::new());
        if old.is_empty() {
            return true;
        }
        let mut ok = true;
        // what goes in each picture: with a content picture, the base without the content and the content alone; without, all of it (a recents card's content
        // faded: drawn from a copy of the list)
        let lists: Vec<(metallium_draw::CommandList, Option<u8>)> = {
            let w = &self.wins[i];
            let Some(f) = &w.frame else { return ok };
            match content {
                Some(cid) => alloc::vec![(split_part(&f.list, false), Some(id)), (split_part(&f.list, true), Some(cid))],
                None if w.text_fade > 0 => alloc::vec![(fade_content(&f.list, &w.pics, 255 - w.text_fade as u32), Some(id))],
                None => alloc::vec![(f.list.clone(), Some(id))],
            }
        };
        // (where each list draws anything at all, a little wider for antialiased edges: a strip, or the part of one, that none of it reaches is transparent and is not drawn; apps on glass leave
        // most of their picture empty, and a new window's whole picture drawn by the CPU was the first frame of every opening animation, some 100 ms)
        let bounds: Vec<Option<Rect>> = lists
            .iter()
            .map(|(l, _)| {
                l.damage_per_command(&self.wins[i].pics, &SoftMeasure)
                    .into_iter()
                    .filter(|r| r.w > 0 && r.h > 0)
                    .map(|r| Rect::new(r.x.saturating_sub(2), r.y.saturating_sub(2), r.w.saturating_add(4), r.h.saturating_add(4)))
                    .reduce(|a, b| a.union(&b))
            })
            .collect();
        // (where the content is: a strip it does not reach, whose content tiles are empty already, leaves the content's picture as it is)
        let reach: Vec<Rect> = match (content, &self.wins[i].frame) {
            (Some(_), Some(f)) => {
                let d = f.list.damage_per_command(&self.wins[i].pics, &SoftMeasure);
                f.list.commands().iter().zip(d).filter(|(c, r)| crate::is_content(c) && !r.is_empty()).map(|(_, r)| Rect::new(r.x, r.y, r.w, r.h)).collect()
            }
            _ => Vec::new(),
        };
        // (in strips of at most `STRIP` rows: a tall picture (a part that scrolls) drawn whole would need two buffers of its size at once; a row of tiles at a time
        // for one that does not show yet)
        let step = if ahead.is_some() { TILE } else { STRIP };
        let strips = merge_rects(old).into_iter().flat_map(|r| (0..(r.h + step - 1) / step).map(move |k| Rect::new(r.x, r.y + k * step, r.w, (r.h - k * step).min(step))));
        for r in strips {
            if let Some(left) = ahead.as_deref_mut() {
                if *left <= 0 {
                    // (not this frame: kept for the next, which comes)
                    if let Some(o) = self.wins[i].scene.old.as_mut() {
                        o.push(r);
                    }
                    self.dirty = true;
                    continue;
                }
                *left -= (r.w * r.h) as i64 * lists.len() as i64;
            }
            for (k, (list, pid)) in lists.iter().enumerate() {
                let Some(pid) = *pid else { continue };
                if k == 1 && !fresh && !reach.iter().any(|c| !c.intersect(&r).is_empty()) && tiles_empty(&self.wins[i].scene.ctiles, r, cols) {
                    continue;
                }
                let px = self.draw_part(i, list, r, bounds[k]);
                let tiles = if k == 0 { &mut self.wins[i].scene.tiles } else { &mut self.wins[i].scene.ctiles };
                classify(&px, r, tiles, cols);
                self.stats.redrawn_px += px.len() as u64;
                ok &= gpu.upload(pid, (r.x, r.y), r.w, r.h, &px);
            }
        }
        ok
    }

    /// Every content picture given back (a window's own picture could not be made): those windows' content is drawn into their own pictures again, and they
    /// make no content picture until the GPU's pictures are lost. Whether there was any.
    /// The picture of one window that is not shown (other than `keep`), the one left longest ago, given back: `false` when there is none. Pictures of windows out of sight are
    /// kept while there is room (recents and going back to an app then cost nothing), and go only when a picture that shows needs the room.
    fn drop_hidden_picture(&mut self, gpu: &mut dyn SceneGpu, keep: usize) -> bool {
        let order = self.draw_order();
        let victim = (0..self.wins.len())
            .filter(|&j| j != keep && !order.contains(&j) && (self.wins[j].scene.pic.is_some() || self.wins[j].scene.content.is_some()))
            .min_by_key(|&j| self.wins[j].stamp);
        let Some(j) = victim else { return false };
        let old = core::mem::take(&mut self.wins[j].scene);
        for (id, _, _) in [old.pic, old.content].into_iter().flatten() {
            gpu.free(id);
            self.scene_ids[id as usize] = false;
        }
        true
    }

    fn drop_content_pictures(&mut self, gpu: &mut dyn SceneGpu) -> bool {
        let mut any = false;
        for w in &mut self.wins {
            w.scene.no_content = true;
            if let Some((id, _, _)) = w.scene.content.take() {
                gpu.free(id);
                self.scene_ids[id as usize] = false;
                w.scene.ctiles.clear();
                w.scene.old = None;
                any = true;
            }
        }
        if any {
            self.dirty = true;
        }
        any
    }

    /// `list` (window `i`'s, or a part of it) drawn into `r` of its picture: premultiplied pixels, from drawing it over black and over white (the two together give
    /// each pixel's colour and how much of what is under it shows through).
    /// Part `r` of window `i`'s picture drawn from `list`, premultiplied; `bounds` is where the list draws anything (None: nowhere), outside which the part is transparent
    /// and is not drawn.
    fn draw_part(&self, i: usize, list: &metallium_draw::CommandList, r: Rect, bounds: Option<Rect>) -> Vec<u32> {
        let n = (r.w * r.h) as usize;
        let mut black = alloc::vec![0u32; n];
        // (the part of `r` anything is drawn in, in the part's own coordinates)
        let Some(b) = bounds.map(|b| b.intersect(&r)).filter(|b| !b.is_empty()) else { return black };
        let b = Rect::new(b.x - r.x, b.y - r.y, b.w, b.h);
        // (Magic letters are not drawn with the rest: they are cut out of it afterwards, by their shapes)
        let magic = list.commands().iter().any(crate::is_magic_ink).then(|| (crate::but_magic_ink(list), crate::magic_ink_alone(list)));
        let mut mask = Vec::new();
        if let Some((_, alone)) = &magic {
            mask = alloc::vec![0u32; n];
            let mut canvas = Canvas::new(&mut mask, r.w, r.h, r.w);
            canvas.set_clip(b);
            render_at(alone, &self.wins[i].pics, &mut canvas, -r.x, -r.y);
        }
        let list = magic.as_ref().map_or(list, |m| &m.0);
        let mut white = alloc::vec![0x00FF_FFFFu32; n];
        // (where the window paints Magic itself its picture is left open, for the wallpaper behind: black in the one drawing and white in the other is what
        // comes out as nothing there, and what is drawn over it later still counts)
        let cut = list.commands().iter().any(crate::is_magic_blit).then(|| [crate::magic_left_open(list, 0x000000), crate::magic_left_open(list, 0xFF_FFFF)]);
        for (k, buf) in [&mut black, &mut white].into_iter().enumerate() {
            let mut canvas = Canvas::new(buf, r.w, r.h, r.w);
            canvas.set_clip(b);
            render_at(cut.as_ref().map_or(list, |c| &c[k]), &self.wins[i].pics, &mut canvas, -r.x, -r.y);
        }
        // (outside `b` black is 0 already, which is what transparent is premultiplied)
        for y in b.y..b.bottom() {
            let row = (y * r.w) as usize;
            for x in (row + b.x as usize)..(row + b.right() as usize) {
                black[x] = premultiplied(black[x], white[x]);
                let cut = mask.get(x).map_or(0, |m| m >> 8 & 255);
                if cut != 0 {
                    // (the letter lifted toward white over the wallpaper it shows, so that it reads on a dark one)
                    black[x] = [0, 8, 16, 24].iter().fold(0, |p, &s| p | ((black[x] >> s & 255) * (255 - cut) + MAGIC_VEIL * cut) / 255 << s);
                }
            }
        }
        black
    }

    /// Whether window `w`'s content (text, symbols, images) has a picture of its own that the GPU fades, so that a fade draws nothing again. None has: recents' cards
    /// no longer fade what they show (SystemUI always asks for a fade of 0), and a second full-screen picture per app window used up the GPU's picture memory (with
    /// four apps open it ran out, and the scenes fell back to the CPU). A fade someone does ask for is drawn again in the window's own picture (`text_fade`).
    pub(crate) fn fades_on_gpu(&self, _w: &Win) -> bool {
        false
    }

    /// The entries that draw a soft shadow `sh` round pane `r` (corner radius `radius` at the window's own size, the window scaled by `k` thousandths): one picture of the shadow
    /// of a small pane cut in nine, its corners drawn as they are (scaled with the window) and its edges stretched. `false` when the GPU refused the picture.
    fn shadow_pieces(&mut self, gpu: &mut dyn SceneGpu, r: Rect, radius: u8, sh: ShadowSpec, k: i32, out: &mut Vec<[u32; 8]>) -> bool {
        if sh.alpha == 0 || r.w < 4 || r.h < 4 {
            return true;
        }
        let key = (radius, sh);
        // (kept in the order they were last drawn in, the latest last)
        let pic = match self.shadow_pics.iter().position(|p| p.key == key) {
            Some(j) => {
                let p = self.shadow_pics.remove(j);
                self.shadow_pics.push(p);
                p
            }
            None => {
                // (a few kept: the least lately used one goes for a new one)
                if self.shadow_pics.len() >= SHADOW_PICS {
                    let id = self.shadow_pics.remove(0).id;
                    gpu.free(id);
                    self.scene_ids[id as usize] = false;
                }
                let (t, c, b, px) = shadow_picture(radius as i32, sh);
                // (no id or no room: the content pictures give theirs back first, as for a window's own picture)
                let mut made = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, t, t));
                if made.is_none() && self.drop_content_pictures(gpu) {
                    made = self.scene_ids.iter().position(|u| !u).filter(|&id| gpu.make(id as u8, t, t));
                }
                let Some(id) = made else { return false };
                if !gpu.upload(id as u8, (0, 0), t, t, &px) {
                    return false;
                }
                self.scene_ids[id] = true;
                let p = ShadowPic { key, id: id as u8, t, c, b };
                self.shadow_pics.push(p);
                p
            }
        };
        let ShadowPic { id, t, c, b, .. } = pic;
        // (smaller when the pane is too small for the corners as they are)
        let k = k.min(r.w * 1000 / (2 * (c - b))).min(r.h * 1000 / (2 * (c - b)));
        if k < 50 {
            return true;
        }
        let (bk, ck) = (b * k / 1000, c * k / 1000);
        let o = Rect::new(r.x - bk, r.y - bk, r.w + 2 * bk, r.h + 2 * bk);
        let (mw, mh) = (o.w - 2 * ck, o.h - 2 * ck);
        let mut piece = |src: Rect, dest: Rect| {
            if dest.w <= 0 || dest.h <= 0 {
                return;
            }
            out.push(if (dest.w, dest.h) == (src.w, src.h) { Entry::picture(id, (src.x, src.y), (dest.x, dest.y), (src.w, src.h), true) } else { Entry::scaled(id, src, dest, true) });
        };
        let (l, rt, tp, bt) = (o.x, o.right() - ck, o.y, o.bottom() - ck);
        piece(Rect::new(0, 0, c, c), Rect::new(l, tp, ck, ck));
        piece(Rect::new(t - c, 0, c, c), Rect::new(rt, tp, ck, ck));
        piece(Rect::new(0, t - c, c, c), Rect::new(l, bt, ck, ck));
        piece(Rect::new(t - c, t - c, c, c), Rect::new(rt, bt, ck, ck));
        piece(Rect::new(c, 0, 2, c), Rect::new(l + ck, tp, mw, ck));
        piece(Rect::new(c, t - c, 2, c), Rect::new(l + ck, bt, mw, ck));
        piece(Rect::new(0, c, c, 2), Rect::new(l, tp + ck, ck, mh));
        piece(Rect::new(t - c, c, c, 2), Rect::new(rt, tp + ck, ck, mh));
        true
    }

    /// What of window `wi`'s picture is old now (its own coordinates; the scene path draws it again before the next frame).
    pub(crate) fn scene_old(&mut self, wi: usize, r: Option<Rect>) {
        let s = &mut self.wins[wi].scene;
        match (r, s.old.as_mut()) {
            (Some(r), Some(v)) => v.push(r),
            _ => s.old = None,
        }
    }
}

/// How many shadow pictures are kept (one for each corner radius and look in use).
const SHADOW_PICS: usize = 16;

/// A shadow's picture on the GPU: the radius and look it was made for, its id, its side `t`, the side `c` of its corner pieces and how far `b` the shadow reaches past the
/// pane's edge in it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShadowPic {
    key: (u8, ShadowSpec),
    id: u8,
    t: i32,
    c: i32,
    b: i32,
}

/// The picture of the shadow of a small pane with corners of `radius` (`t` x `t`, premultiplied black): the pane at `(b, b)`, see-through itself, and the shadow round it
/// (the pane's shape moved by `(dx, dy)`, fading out over `spread`); its middle rows and columns are alike, so its edges can be stretched. Returns `(t, c, b, pixels)`.
pub(crate) fn shadow_picture(radius: i32, sh: ShadowSpec) -> (i32, i32, i32, Vec<u32>) {
    let s = (sh.spread as i32).max(1);
    let (dx, dy) = (sh.dx as i32, sh.dy as i32);
    let m = dx.abs().max(dy.abs());
    let b = s + m + 1;
    let c = b + radius + m + 2;
    let t = 2 * c + 2;
    let p = t - 2 * b;
    // (1/16 pixel: the distance from a pixel's middle to a rounded rectangle `(x0, y0)`, `p` square, corner radius `radius`; negative inside)
    let dist = |x: i64, y: i64, x0: i64, y0: i64| -> i64 {
        let (half, rr) = ((p as i64) * 8, radius as i64 * 16);
        let (cx, cy) = (x0 * 16 + half, y0 * 16 + half);
        let (qx, qy) = ((x - cx).abs() - (half - rr), (y - cy).abs() - (half - rr));
        let (ox, oy) = (qx.max(0), qy.max(0));
        ((ox * ox + oy * oy) as u64).isqrt() as i64 + qx.max(qy).min(0) - rr
    };
    let (sx, h) = (s as i64 * 16, s as i64 * 16 / 2);
    let mut px = alloc::vec![0u32; (t * t) as usize];
    for y in 0..t {
        for x in 0..t {
            let (mx, my) = (x as i64 * 16 + 8, y as i64 * 16 + 8);
            if dist(mx, my, b as i64, b as i64) <= 0 {
                continue;
            }
            let d = dist(mx, my, (b + dx) as i64, (b + dy) as i64);
            // (1 - u)^3 over (-spread/2, spread): whole well inside the moved shape, then a long tail that fades out with no edge (in thousandths)
            let u = ((d + h) * 1000 / (sx + h)).clamp(0, 1000);
            let f = (1000 - u).pow(3) / 1_000_000;
            let a = (sh.alpha as i64 * f / 1000) as u32;
            px[(y * t + x) as usize] = a << 24;
        }
    }
    (t, c, b, px)
}

/// The tiles of kind `kind` of a `pw` x `ph` picture's map that `src` (picture coordinates) reaches, as rectangles of the picture (clipped to `src`) added to `out`: the tiles of a row
/// next to each other joined, and a row's rectangle joined with the one above when they match. Returns how many were added.
fn tile_rects(tiles: &[u8], pw: i32, ph: i32, src: Rect, kind: u8, out: &mut Vec<[u32; 2]>) -> u32 {
    let cols = tiles_in(pw);
    let (c0, c1) = (src.x.max(0) / TILE, (src.right().min(pw) + TILE - 1) / TILE);
    let (r0, r1) = (src.y.max(0) / TILE, (src.bottom().min(ph) + TILE - 1) / TILE);
    let start = out.len();
    // (the rectangles still open below the previous row: index in `out`, and its column span)
    let mut open: Vec<(usize, i32, i32)> = Vec::new();
    for ty in r0..r1 {
        let mut next: Vec<(usize, i32, i32)> = Vec::new();
        let mut tx = c0;
        while tx < c1 {
            if tiles[(ty * cols + tx) as usize] != kind {
                tx += 1;
                continue;
            }
            let a = tx;
            while tx < c1 && tiles[(ty * cols + tx) as usize] == kind {
                tx += 1;
            }
            let r = Rect::new(a * TILE, ty * TILE, (tx - a) * TILE, TILE).intersect(&src);
            if r.is_empty() {
                continue;
            }
            // the same columns as a rectangle that ended on the row above: it grows down
            if let Some(&(k, _, _)) = open.iter().find(|&&(k, oa, ob)| oa == a && ob == tx && {
                let [p, s] = out[k];
                (p & 0xFFFF) as i32 == r.x && (s & 0xFFFF) as i32 == r.w && ((p >> 16) + (s >> 16)) as i32 == r.y
            }) {
                let s = out[k][1];
                out[k][1] = (s & 0xFFFF) | (((s >> 16) as i32 + r.h) as u32) << 16;
                next.push((k, a, tx));
            } else {
                out.push([r.x as u32 | (r.y as u32) << 16, r.w as u32 | (r.h as u32) << 16]);
                next.push((out.len() - 1, a, tx));
            }
        }
        open = next;
    }
    (out.len() - start) as u32
}

/// Rectangles that overlap joined into one, so nothing is drawn twice.
fn merge_rects(mut v: Vec<Rect>) -> Vec<Rect> {
    let mut i = 0;
    while i < v.len() {
        let mut j = i + 1;
        let mut grew = false;
        while j < v.len() {
            if v[i].overlaps(&v[j]) {
                v[i] = v[i].union(&v[j]);
                v.swap_remove(j);
                grew = true;
            } else {
                j += 1;
            }
        }
        if !grew {
            i += 1;
        }
    }
    v
}

/// Whether window `w`'s picture is put over what is under it: not a wallpaper's own, unless it is open to the system's wallpaper.
fn blended(w: &crate::Win) -> bool {
    w.kind != Kind::Wallpaper || w.magic.painted().len() != 0
}
