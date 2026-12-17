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
    /// Draw the frame from `entries` (see [`Entry`]) and get it ready to present.
    fn scene(&mut self, entries: &[[u32; 8]]) -> bool;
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

    /// A glass pane over `r` (blur, tint, corner radius, rim).
    pub fn glass(r: Rect, g: &GlassSpec) -> [u32; 8] {
        let k = g.blur as u32 | (g.radius as u32 & 0xFF) << 8 | (g.edge as u32 & 0xFF) << 16 | (g.refract as i8 as u8 as u32) << 24;
        [2, k, g.tint & 0xFF_FFFF | (g.tint_alpha as u32) << 24, r.x as u16 as u32 | (r.y as u16 as u32) << 16, r.w as u32 & 0xFFFF | (r.h as u32 & 0xFFFF) << 16, 0, 0, 0]
    }
}

/// How many pictures the GPU holds for windows (`GPU_PICTURE` ids 0 to 62).
pub const SCENE_PICS: usize = 63;

/// A window's picture on the GPU: its id and size, and what of it is old (in the window's own coordinates; `None`: all of it).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScenePic {
    pub(crate) pic: Option<(u8, i32, i32)>,
    pub(crate) old: Option<Vec<Rect>>,
}

impl<P: Pages> WindowService<P> {
    /// Where window `i` shows on the screen in a scene: its picture's place (the window's (0, 0)), the part of the screen it shows, and the size its picture needs.
    fn scene_place(&self, i: usize) -> ((i32, i32), Rect, (i32, i32)) {
        let (sw, sh) = self.screen;
        let screen = Rect::new(0, 0, sw, sh);
        let w = &self.wins[i];
        if let Some((_, home)) = w.page {
            let at = (home.x + w.page_shift.unwrap_or(0), home.y);
            return (at, Rect::new(at.0, at.1, home.w, home.h).intersect(&screen), (home.w, home.h));
        }
        let size = match w.layer_rect {
            Some(l) => (l.w, l.h),
            None => {
                let o = w.origin();
                (w.rect.right() - o.0, w.rect.bottom() - o.1)
            }
        };
        // (a sliding layer is drawn at its rectangle, from its picture's top left; anything else from where its coordinates start)
        let at = if w.layer_slide && w.layer_rect.is_some() { (w.rect.x, w.rect.y) } else { w.origin() };
        let shows = if w.layer_slide { Rect::new(at.0, at.1, size.0, size.1).intersect(&w.rect) } else { w.rect };
        (at, shows.intersect(&screen), size)
    }

    /// Something must be drawn for the scene path (as [`needs_frame`](Self::needs_frame)).
    pub fn scene_wanted(&self) -> bool {
        self.needs_frame()
    }

    /// Draw a frame with the GPU (see the module): the windows' pictures brought up to date, then the scene. `false` when the GPU refused something (the caller then draws
    /// frames the ordinary way, after [`damage_all`](Self::damage_all)).
    pub fn compose_scene(&mut self, gpu: &mut dyn SceneGpu) -> bool {
        // (the damage is what the ordinary way redraws: here every frame is the whole screen from the pictures)
        self.damage.rects.clear();
        self.damage_hi.rects.clear();
        self.all_dirty = false;
        self.pager_dirty = false;
        self.prebuild = false;
        for id in core::mem::take(&mut self.scene_frees) {
            gpu.free(id);
        }
        let order = self.visible_order();
        let mut entries: Vec<[u32; 8]> = alloc::vec![Entry::clear(0)];
        let mut ok = true;
        for &i in &order {
            let (at, shows, size) = self.scene_place(i);
            if size.0 <= 0 || size.1 <= 0 || self.wins[i].frame.is_none() {
                continue;
            }
            ok &= self.scene_picture(i, size, gpu);
            let w = &self.wins[i];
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
                if !src.is_empty() {
                    entries.push(Entry::picture(id, (src.x, src.y), (src.x + at.0, src.y + at.1), (src.w, src.h), w.kind != Kind::Wallpaper));
                }
            }
        }
        ok &= gpu.scene(&entries);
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
            self.wins[i].scene = ScenePic { pic: Some((id as u8, size.0, size.1)), old: None };
        }
        let Some((id, pw, ph)) = self.wins[i].scene.pic else { return false };
        let whole = Rect::new(0, 0, pw, ph);
        let old: Vec<Rect> = match self.wins[i].scene.old.take() {
            None => alloc::vec![whole],
            Some(v) => v.into_iter().map(|r| r.intersect(&whole)).filter(|r| !r.is_empty()).collect(),
        };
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
