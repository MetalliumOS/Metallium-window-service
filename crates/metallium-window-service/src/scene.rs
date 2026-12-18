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
    pub fn scaled(id: u8, src: Rect, dest: Rect, blend: bool) -> [u32; 8] {
        let mut e = Self::picture(id, (src.x, src.y), (dest.x, dest.y), (src.w, src.h), blend);
        e[0] |= 1 << 16;
        e[5] = dest.w as u32 & 0xFFFF | (dest.h as u32 & 0xFFFF) << 16;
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
/// A tile with nothing in it, one with see-through pixels, one whose pixels are all opaque.
const EMPTY: u8 = 0;
/// How many tiles `v` pixels take.
fn tiles_in(v: i32) -> i32 {
    (v + TILE - 1) / TILE
}
const MIXED: u8 = 1;
const OPAQUE: u8 = 2;

/// A window's picture on the GPU: its id and size, and what of it is old (in the window's own coordinates; `None`: all of it).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScenePic {
    pub(crate) pic: Option<(u8, i32, i32)>,
    pub(crate) old: Option<Vec<Rect>>,
    /// Per [`TILE`] square of the picture, row after row: [`EMPTY`], [`MIXED`] or [`OPAQUE`] (empty until the whole picture was drawn once).
    pub(crate) tiles: Vec<u8>,
}

impl<P: Pages> WindowService<P> {
    /// Where window `i` shows on the screen in a scene: its picture's place (the window's (0, 0)), the part of the screen it shows, and the size its picture needs.
    fn scene_place(&self, i: usize) -> ((i32, i32), Rect, (i32, i32)) {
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
            None => {
                let o = w.origin();
                (w.rect.right() - o.0, w.rect.bottom() - o.1)
            }
        };
        // (no picture larger than twice the screen either way, whatever a client asks)
        let size = (size.0.min(2 * sw), size.1.min(2 * sh));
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
        let order = self.visible_order();
        let mut entries: Vec<[u32; 8]> = alloc::vec![Entry::clear(0)];
        let mut rects: Vec<[u32; 2]> = Vec::new();
        let mut ok = true;
        for &i in &order {
            let (at, shows, size) = self.scene_place(i);
            if size.0 <= 0 || size.1 <= 0 || self.wins[i].frame.is_none() {
                continue;
            }
            ok &= self.scene_picture(i, size, gpu);
            let w = &self.wins[i];
            if let Some(d) = w.scale {
                // fitted into `d`: the glass panes and the whole picture, scaled
                let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
                let (kx, ky) = (|v: i32| v * d.w / size.0, |v: i32| v * d.h / size.1);
                for (gr, spec) in w.glass.iter().flatten() {
                    let r = Rect::new(d.x + kx(gr.x), d.y + ky(gr.y), kx(gr.w), ky(gr.h));
                    if r.intersect(&screen).is_empty() || r.w < 8 || r.h < 8 || spec.blur < 3 {
                        continue;
                    }
                    let mut spec = *spec;
                    spec.radius = kx(spec.radius as i32).clamp(0, 255) as _;
                    entries.push(Entry::glass(r, &spec));
                }
                if let (Some((id, pw, ph)), false) = (w.scene.pic, d.intersect(&screen).is_empty()) {
                    entries.push(Entry::scaled(id, Rect::new(0, 0, pw, ph), d, w.kind != Kind::Wallpaper));
                }
                continue;
            }
            for (gr, spec) in w.glass.iter().flatten() {
                // (a pane shows only where its window does: a shade pulled part of the way is glass down to its finger, not over the whole screen)
                let mut r = Rect::new(gr.x + at.0, gr.y + at.1, gr.w, gr.h).intersect(&shows);
                if r.is_empty() || spec.blur < 3 {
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
                entries.push(Entry::glass(r, &spec));
            }
            if let Some((id, pw, ph)) = w.scene.pic {
                let src = Rect::new(shows.x - at.0, shows.y - at.1, shows.w, shows.h).intersect(&Rect::new(0, 0, pw, ph));
                let blend = w.kind != Kind::Wallpaper;
                if src.is_empty() {
                } else if blend && w.scene.tiles.len() == (tiles_in(pw) * tiles_in(ph)) as usize {
                    // only the tiles with something in them: opaque ones then the others (each kind as rectangles, a row's neighbours joined, rows that match joined)
                    let first = rects.len() as u32;
                    let o = tile_rects(&w.scene.tiles, pw, ph, src, OPAQUE, &mut rects);
                    let m = tile_rects(&w.scene.tiles, pw, ph, src, MIXED, &mut rects);
                    if o + m > 0 {
                        entries.push(Entry::tiles(id, (src.x, src.y), (src.x + at.0, src.y + at.1), (src.w, src.h), first, o, m));
                    }
                } else {
                    entries.push(Entry::picture(id, (src.x, src.y), (src.x + at.0, src.y + at.1), (src.w, src.h), blend));
                }
            }
        }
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

    /// Window `i`'s picture made (or made again at a new size) and what is old of it drawn and sent.
    fn scene_picture(&mut self, i: usize, size: (i32, i32), gpu: &mut dyn SceneGpu) -> bool {
        let fits = self.wins[i].scene.pic.is_some_and(|(_, w, h)| (w, h) == size);
        if !fits {
            if let Some((id, _, _)) = self.wins[i].scene.pic.take() {
                gpu.free(id);
                self.scene_ids[id as usize] = false;
            }
            let Some(id) = self.scene_ids.iter().position(|u| !u) else { return false };
            if !gpu.make(id as u8, size.0, size.1) {
                return false;
            }
            self.scene_ids[id] = true;
            let (tx, ty) = (tiles_in(size.0), tiles_in(size.1));
            self.wins[i].scene = ScenePic { pic: Some((id as u8, size.0, size.1)), old: None, tiles: alloc::vec![EMPTY; (tx * ty) as usize] };
        }
        let Some((id, pw, ph)) = self.wins[i].scene.pic else { return false };
        let whole = Rect::new(0, 0, pw, ph);
        // (what is drawn again is whole tiles, so that each one's emptiness is known again)
        let to_tiles = |r: Rect| {
            let (x0, y0) = (r.x.div_euclid(TILE) * TILE, r.y.div_euclid(TILE) * TILE);
            let (x1, y1) = ((r.right() + TILE - 1).div_euclid(TILE) * TILE, (r.bottom() + TILE - 1).div_euclid(TILE) * TILE);
            Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(&whole)
        };
        let old: Vec<Rect> = match self.wins[i].scene.old.take() {
            None => alloc::vec![whole],
            Some(v) => v.into_iter().map(|r| to_tiles(r.intersect(&whole))).filter(|r| !r.is_empty()).collect(),
        };
        let cols = tiles_in(pw);
        self.wins[i].scene.old = Some(Vec::new());
        let mut ok = true;
        for r in merge_rects(old) {
            // over black and over white: the two together give each pixel's colour and how much of what is under it shows through
            let n = (r.w * r.h) as usize;
            let mut black = alloc::vec![0u32; n];
            let mut white = alloc::vec![0x00FF_FFFFu32; n];
            let w = &self.wins[i];
            let Some(f) = &w.frame else { return ok };
            for buf in [&mut black, &mut white] {
                let mut canvas = Canvas::new(buf, r.w, r.h, r.w);
                canvas.set_clip(Rect::new(0, 0, r.w, r.h));
                render_at(&f.list, &w.pics, &mut canvas, -r.x, -r.y);
            }
            for (b, wh) in black.iter_mut().zip(white.iter()) {
                *b = premultiplied(*b, *wh);
            }
            // each tile of `r` (it is made of whole tiles, or reaches the picture's edge): empty, opaque or neither
            let tiles = &mut self.wins[i].scene.tiles;
            for ty in (r.y / TILE)..(r.bottom() + TILE - 1) / TILE {
                for tx in (r.x / TILE)..(r.right() + TILE - 1) / TILE {
                    let t = Rect::new(tx * TILE, ty * TILE, TILE, TILE).intersect(&r);
                    let (mut any, mut all) = (false, true);
                    for y in t.y..t.bottom() {
                        let row = ((y - r.y) * r.w + (t.x - r.x)) as usize;
                        for &p in &black[row..row + t.w as usize] {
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
            self.stats.redrawn_px += n as u64;
            ok &= gpu.upload(id, (r.x, r.y), r.w, r.h, &black);
        }
        ok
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
