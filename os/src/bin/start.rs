//! start: the start screen (the launcher, `role = launcher`) on the window service, in the manner of Windows Phone 8.1's: the pinned apps as tiles that are windows onto the
//! wallpaper (it stays still while they scroll over it), on a dark page; a swipe to the left shows every app in order of name.
//! - Start: tiles small, medium or wide in a grid that scrolls up and down. A tap starts the app; a long press picks a tile up: it can be moved, made another size, or unpinned.
//! - Apps: the installed apps under letter squares. A tap starts one; a long press offers to pin it to start (or unpin it); a tap on a letter shows all letters.
//!
//! Drawn for the GPU compositor: each page's content is cut into strips of [`PIECE`] rows, each a window whose picture the window service keeps; scrolling and sliding only
//! move those pictures (a layer rectangle each), so no frame of a scroll or a slide is drawn again. A strip is drawn when it comes near the screen or what it shows changes.
//! The tile picked up is a window of its own that follows the finger; the letters and the menu are another, over everything.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use metallium_draw::{CommandList, FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::sync::Mutex;
use metallium_programs::*;
use metallium_window::os::Windows;
use metallium_window::proto::{Event, Kind, Phase};
use metallium_window::scroll::Scroll;
use metallium_window::ui::{self, Theme};
use metallium_window::Window;

#[derive(Default)]
struct Start;

/// The photo, 540 x 1170, three bytes a pixel: a data file of the desktop (`os/share/`), not part of the program.
const PHOTO_PATH: &str = "/system/usr/share/desktop/wallpaper.rgb";
const PHOTO_W: i32 = 540;
const PHOTO_H: i32 = 1170;
const PHOTO_ID: u32 = 1;

/// The photo's file as it is (three bytes a pixel: kept that way, a quarter smaller than as words, while start lives).
fn photo_bytes() -> Option<Vec<u8>> {
    fs::read(PHOTO_PATH).ok().filter(|b| b.len() == (PHOTO_W * PHOTO_H * 3) as usize)
}

/// The photo blurred as Look & feel's glass blur says (`blur`, in screen pixels on a screen `screen_w` wide): three box blurs each way, near enough a
/// gaussian. The tiles show the wallpaper, so this is how blurred they are; done once a look, not every frame.
fn blurred(rgb: &[u8], blur: u8, screen_w: i32) -> Vec<u32> {
    let (w, h) = (PHOTO_W as usize, PHOTO_H as usize);
    let r = ((blur as i32 * PHOTO_W as i32 / screen_w.max(1)) / 2).clamp(0, 60) as usize;
    let mut a: Vec<u32> = rgb.chunks_exact(3).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
    if r == 0 || a.len() != w * h {
        return a;
    }
    let mut b = alloc::vec![0u32; w * h];
    // one pass along a line of `n` pixels `step` apart from `start`, from `src` to `dst`: each the mean of the 2r+1 round it (the edge pixel repeated)
    let pass = |src: &[u32], dst: &mut [u32], start: usize, step: usize, n: usize| {
        let at = |i: isize| src[start + (i.clamp(0, n as isize - 1) as usize) * step];
        let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
        for i in -(r as isize)..=(r as isize) {
            let p = at(i);
            sr += p >> 16 & 255;
            sg += p >> 8 & 255;
            sb += p & 255;
        }
        let d = (2 * r + 1) as u32;
        for i in 0..n as isize {
            dst[start + i as usize * step] = (sr / d) << 16 | (sg / d) << 8 | sb / d;
            let (o, n2) = (at(i - r as isize), at(i + r as isize + 1));
            sr = sr + (n2 >> 16 & 255) - (o >> 16 & 255);
            sg = sg + (n2 >> 8 & 255) - (o >> 8 & 255);
            sb = sb + (n2 & 255) - (o & 255);
        }
    };
    for _ in 0..3 {
        for y in 0..h {
            pass(&a, &mut b, y * w, 1, w);
        }
        for x in 0..w {
            pass(&b, &mut a, x, w, h);
        }
    }
    a
}

/// The page's colour (8.1's dark theme), and the text on it.
const BG: u32 = 0x000000;
const INK: u32 = 0xFFFFFF;
/// How much of the accent lies over the wallpaper in a tile (of 255): enough to tell tiles from the page, little enough to see the picture.
const TILE_TINT: u32 = 60;

/// The photo scaled to cover the screen, centred; dark over the bands the system's bars will have.
fn wallpaper(w: i32, h: i32) -> CommandList {
    let mut l = CommandList::new();
    let (sw, sh) = if w * PHOTO_H >= h * PHOTO_W { (w, w * PHOTO_H / PHOTO_W) } else { (h * PHOTO_W / PHOTO_H, h) };
    let _ = l.fill(Rect::new(0, 0, w, h), BG);
    let _ = l.push_clip(Rect::new(0, 0, w, h));
    let _ = l.blit_scaled(ImageId(PHOTO_ID), Rect::new((w - sw) / 2, (h - sh) / 2, sw, sh), 0, 255);
    let _ = l.pop_clip();
    let (top, nav) = (top_h(h), nav_h(h));
    let _ = l.fill(Rect::new(0, 0, w, top), BG);
    let _ = l.fill(Rect::new(0, h - nav, w, nav), BG);
    l
}

/// Where the pinned tiles are kept: `v 1`, then a line `t ID SIZE` a tile, in their order (SIZE `s`, `m` or `w`).
const LAYOUT_PATH: &str = "/data/start-layout";

/// The installed apps as start knows them, for the whole session: an app's number is its place here, which never changes (an uninstalled app stays, not `present`).
struct AppInfo {
    id: &'static str,
    name: &'static str,
    present: bool,
}

static APPS: Mutex<Vec<AppInfo>> = Mutex::new(Vec::new());
static THEME: Mutex<Option<Theme>> = Mutex::new(None);

fn th() -> Theme {
    THEME.lock().unwrap_or_default()
}

fn leak(s: &str) -> &'static str {
    alloc::boxed::Box::leak(String::from(s).into_boxed_str())
}

fn intern(id: &str) -> Option<u8> {
    let mut apps = APPS.lock();
    if let Some(i) = apps.iter().position(|a| a.id == id) {
        return Some(i as u8);
    }
    if apps.len() >= 255 {
        return None;
    }
    let id = leak(id);
    apps.push(AppInfo { id, name: id, present: false });
    Some(apps.len() as u8 - 1)
}

fn app_name(a: u8) -> &'static str {
    APPS.lock().get(a as usize).map_or("?", |a| a.name)
}

fn app_id(a: u8) -> &'static str {
    APPS.lock().get(a as usize).map_or("", |a| a.id)
}

fn app_present(a: u8) -> bool {
    APPS.lock().get(a as usize).is_some_and(|a| a.present)
}

fn present_apps() -> Vec<u8> {
    APPS.lock().iter().enumerate().filter(|(_, a)| a.present).map(|(i, _)| i as u8).collect()
}

/// Ask the program manager which apps are installed. True when that changed; `None` when it did not answer.
fn refresh_apps() -> Option<bool> {
    let list = metallium_programs::apps::list().ok()?;
    let mut changed = false;
    let mut seen: Vec<u8> = Vec::new();
    for e in &list {
        let Some(i) = intern(&e.id) else { continue };
        seen.push(i);
        let mut apps = APPS.lock();
        let a = &mut apps[i as usize];
        if !a.present || a.name != e.name {
            changed = true;
            a.present = true;
            if a.name != e.name {
                a.name = leak(&e.name);
            }
        }
    }
    for (i, a) in APPS.lock().iter_mut().enumerate() {
        if a.present && !seen.contains(&(i as u8)) {
            a.present = false;
            changed = true;
        }
    }
    Some(changed)
}

/// The bands kept for the system's bars (the status bar at the top, the navigation bar at the bottom): the pages are between them.
fn top_h(h: i32) -> i32 {
    (h / 28).max(40)
}
fn nav_h(h: i32) -> i32 {
    (h / 18).max(48)
}

fn letter_of(name: &str) -> char {
    match name.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_lowercase(),
        _ => '#',
    }
}

const LETTERS: &str = "#abcdefghijklmnopqrstuvwxyz";

/// A long press (ticks of 10 ms), and how far a finger moves before it is not a tap.
const HOLD_TICKS: u64 = 45;
const SLOP: i32 = 24;

/// The rows of a page's content each strip holds, and how many strip windows there are (both pages, while they slide, fit).
const PIECE: i32 = 512;
const POOL: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Size {
    Small,
    Medium,
    Wide,
}

impl Size {
    fn span(self) -> (i32, i32) {
        match self {
            Size::Small => (1, 1),
            Size::Medium => (2, 2),
            Size::Wide => (4, 2),
        }
    }
    fn code(self) -> &'static str {
        match self {
            Size::Small => "s",
            Size::Medium => "m",
            Size::Wide => "w",
        }
    }
    fn parse(s: &str) -> Option<Size> {
        match s {
            "s" => Some(Size::Small),
            "m" => Some(Size::Medium),
            "w" => Some(Size::Wide),
            _ => None,
        }
    }
    fn next(self) -> Size {
        match self {
            Size::Medium => Size::Small,
            Size::Small => Size::Wide,
            Size::Wide => Size::Medium,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Tile {
    app: u8,
    size: Size,
}

#[derive(Clone, Copy)]
struct Grid {
    m: i32,
    g: i32,
    cell: i32,
    cols: i32,
}

fn grid(w: i32, cols: i32) -> Grid {
    let m = w / 24;
    let g = (w / 90).max(6);
    Grid { m, g, cell: ((w - 2 * m - (cols - 1) * g) / cols).max(1), cols }
}

/// The tiles' places (content coordinates) packed row by row, each where it first fits, and the bottom of the last row.
fn pack(tiles: &[Tile], gr: &Grid) -> (Vec<Rect>, i32) {
    let cols = gr.cols as usize;
    let mut occ: Vec<[bool; 6]> = Vec::new();
    let mut out = Vec::with_capacity(tiles.len());
    let step = gr.cell + gr.g;
    for t in tiles {
        let (sw, sh) = t.size.span();
        let (sw, sh) = ((sw as usize).min(cols), sh as usize);
        let mut row = 0usize;
        let (r0, c0) = 'find: loop {
            while occ.len() < row + sh {
                occ.push([false; 6]);
            }
            for col in 0..=cols - sw {
                if (row..row + sh).all(|r| (col..col + sw).all(|c| !occ[r][c])) {
                    break 'find (row, col);
                }
            }
            row += 1;
        };
        for r in r0..r0 + sh {
            for c in c0..c0 + sw {
                occ[r][c] = true;
            }
        }
        out.push(Rect::new(gr.m + c0 as i32 * step, gr.m + r0 as i32 * step, sw as i32 * step - gr.g, sh as i32 * step - gr.g));
    }
    let rows = occ.iter().rposition(|r| r.iter().any(|&b| b)).map_or(0, |r| r + 1) as i32;
    (out, gr.m + rows * step)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row {
    Letter(char),
    App(u8),
}

fn app_rows() -> Vec<Row> {
    let mut apps = present_apps();
    apps.sort_by_key(|&a| {
        let n = app_name(a);
        (letter_of(n) != '#', n.to_ascii_lowercase())
    });
    let mut out = Vec::new();
    let mut last = None;
    for a in apps {
        let c = letter_of(app_name(a));
        if last != Some(c) {
            out.push(Row::Letter(c));
            last = Some(c);
        }
        out.push(Row::App(a));
    }
    out
}

fn text(l: &mut CommandList, x: i32, y: i32, face: FaceId, color: u32, alpha: u32, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(x - b.x, y - b.y, face, color, alpha, s);
}

fn centred(l: &mut CommandList, r: Rect, face: FaceId, color: u32, alpha: u32, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, color, alpha, s);
}

fn stroke(l: &mut CommandList, x0: i32, y0: i32, x1: i32, y1: i32, w: i32, color: u32) {
    let _ = l.line((x0 * 16, y0 * 16), (x1 * 16, y1 * 16), w * 16, color, 255);
}

/// A square outline `w` wide just inside `r`.
fn frame(l: &mut CommandList, r: Rect, w: i32, color: u32, alpha: u32) {
    let _ = l.fill_round(Rect::new(r.x, r.y, r.w, w), 0, color, alpha);
    let _ = l.fill_round(Rect::new(r.x, r.y + r.h - w, r.w, w), 0, color, alpha);
    let _ = l.fill_round(Rect::new(r.x, r.y + w, w, r.h - 2 * w), 0, color, alpha);
    let _ = l.fill_round(Rect::new(r.x + r.w - w, r.y + w, w, r.h - 2 * w), 0, color, alpha);
}

/// `band` filled with `color` except where `holes` are (each hole's part inside the band is left as it is: what is under the window shows there).
fn fill_except(l: &mut CommandList, band: Rect, holes: &[Rect], color: u32) {
    let hs: Vec<Rect> = holes.iter().map(|h| h.intersect(&band)).filter(|h| !h.is_empty()).collect();
    let mut ys: Vec<i32> = alloc::vec![band.y, band.bottom()];
    for h in &hs {
        ys.push(h.y);
        ys.push(h.bottom());
    }
    ys.sort_unstable();
    ys.dedup();
    for p in ys.windows(2) {
        let (y0, y1) = (p[0], p[1]);
        let mut xs: Vec<(i32, i32)> = hs.iter().filter(|h| h.y < y1 && h.bottom() > y0).map(|h| (h.x, h.right())).collect();
        xs.sort_unstable();
        let mut x = band.x;
        for (a, b) in xs {
            if a > x {
                let _ = l.fill(Rect::new(x, y0, a - x, y1 - y0), color);
            }
            x = x.max(b);
        }
        if x < band.right() {
            let _ = l.fill(Rect::new(x, y0, band.right() - x, y1 - y0), color);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Start,
    Apps,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Still,
    Scroll,
    Slide(i32),
    Held,
    Drag,
    Done,
}

/// Two fingers on a tile: the tile, and the squared distance between the fingers a step was last made at (or they began at).
#[derive(Clone, Copy, Debug)]
struct Pinch {
    tile: usize,
    d2: i64,
}

#[derive(Clone, Copy, Debug)]
struct Finger {
    id: u8,
    page: Page,
    /// Where it went down on the screen, across (a slide is measured on the screen: the page under the finger moves with it).
    sx0: i32,
    x0: i32,
    y0: i32,
    x: i32,
    y: i32,
    t0: u64,
    mode: Mode,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lit {
    Tile(usize),
    Row(usize),
    AllApps,
}

/// A strip window: which strip of which page it shows (`None`: it is free, with no size), the layer it was last given, and whether what it shows must be drawn again.
struct Piece {
    win: Window,
    at: Option<(Page, i32)>,
    layer: (i32, i32, u32, u32),
    stale: bool,
}

struct Ui {
    win: Windows,
    wall: Window,
    /// The photo as read, and the blur it was last uploaded with (none: not yet).
    photo: Option<Vec<u8>>,
    photo_blur: Option<u8>,
    /// Over the strips, drawn empty: every touch on the pages comes to it, in coordinates that stay put (a strip's start at its layer's corner, which moves with
    /// every step of a scroll, and a strip is used again for another part of the page: a touch given in a strip's could be read a whole strip away).
    touch: Window,
    pieces: Vec<Piece>,
    /// The tile picked up, and the letters' grid or the menu: windows over the strips.
    held: Window,
    over: Window,
    held_layer: Option<(i32, i32, u32, u32)>,
    over_up: bool,
    size: (i32, i32),
    tiles: Vec<Tile>,
    rects: Vec<Rect>,
    content_h: i32,
    rows: Vec<Row>,
    start_scroll: Scroll,
    apps_scroll: Scroll,
    /// How far the pages are slid (0: start; the width: apps), and where to.
    slide: i32,
    slide_to: i32,
    finger: Option<Finger>,
    lit: Option<Lit>,
    edit: Option<usize>,
    /// While a tile picked up is moved: its top left (view coordinates).
    held_at: Option<(i32, i32)>,
    /// Where on the tile the finger holds it (from its top left), and where (view x, content y) the last swap happened.
    grab: (i32, i32),
    swap_at: Option<(i32, i32)>,
    /// A second finger on start (id and place), and the pinch it makes on a tile: spread grows the tile, squeeze makes it smaller.
    second: Option<(u8, i32, i32)>,
    pinch: Option<Pinch>,
    menu: Option<(u8, usize)>,
    letters: bool,
}

impl Ui {
    fn top(&self) -> i32 {
        top_h(self.size.1)
    }
    fn view(&self) -> (i32, i32) {
        let (w, h) = self.size;
        (w, (h - top_h(h) - nav_h(h)).max(1))
    }
    fn grid(&self) -> Grid {
        grid(self.size.0, if th().more_tiles() { 6 } else { 4 })
    }
    fn row_h(&self) -> i32 {
        (self.size.0 / 8).max(48)
    }
    fn rows_top(&self) -> i32 {
        self.size.0 / 24
    }
    fn page_h(&self, p: Page) -> i32 {
        match p {
            Page::Start => self.content_h,
            Page::Apps => self.rows_top() + self.rows.len() as i32 * self.row_h() + self.size.0 / 24,
        }
    }
    fn scroll(&self, p: Page) -> &Scroll {
        match p {
            Page::Start => &self.start_scroll,
            Page::Apps => &self.apps_scroll,
        }
    }
    fn scroll_mut(&mut self, p: Page) -> &mut Scroll {
        match p {
            Page::Start => &mut self.start_scroll,
            Page::Apps => &mut self.apps_scroll,
        }
    }
    /// How far right of the screen's left edge a page is drawn now.
    fn page_x(&self, p: Page) -> i32 {
        match p {
            Page::Start => -self.slide,
            Page::Apps => self.view().0 - self.slide,
        }
    }
    fn front(&self) -> Page {
        if self.slide_to >= self.view().0 {
            Page::Apps
        } else {
            Page::Start
        }
    }

    fn repack(&mut self) {
        let gr = self.grid();
        let (rects, end) = pack(&self.tiles, &gr);
        self.rects = rects;
        self.content_h = end + gr.g + self.size.0 / 6;
        let vh = self.view().1;
        let (sh, ah) = (self.page_h(Page::Start), self.page_h(Page::Apps));
        self.start_scroll.set_bounds(vh, sh);
        self.apps_scroll.set_bounds(vh, ah);
    }

    fn all_apps_rect(&self) -> Rect {
        let gr = self.grid();
        let w = self.size.0;
        let end = self.content_h - w / 6;
        Rect::new(w / 2, end, w / 2 - gr.m, w / 6 - gr.g)
    }

    /// Everything of a page is to be drawn again (`None`: of both).
    fn stale(&mut self, p: Option<Page>) {
        for pc in &mut self.pieces {
            if p.is_none() || pc.at.map(|a| a.0) == p {
                pc.stale = true;
            }
        }
    }
    /// The strips of start that show content rectangle `r` are to be drawn again.
    fn stale_rect(&mut self, r: Rect) {
        for pc in &mut self.pieces {
            if let Some((Page::Start, k)) = pc.at {
                if r.y < (k + 1) * PIECE && r.bottom() > k * PIECE {
                    pc.stale = true;
                }
            }
        }
    }

    /// The strips where the pages are now: those that show (and one more each way, at rest) get a window, drawn if it is new or stale, and the layer it is at; the
    /// others are freed. Only layers change while a page scrolls or slides.
    fn sync(&mut self) {
        let (w, vh) = self.view();
        let top = self.top();
        let moving = self.slide != self.slide_to || matches!(self.finger, Some(Finger { mode: Mode::Slide(_), .. }));
        let mut want: Vec<(Page, i32)> = Vec::new();
        let front = if self.slide * 2 >= w { Page::Apps } else { Page::Start };
        for p in [Page::Start, Page::Apps] {
            // (the page off the screen keeps the strips of its view drawn, beside the screen, so a slide starts with nothing to draw; the page in front one more
            // each way at rest, for a scroll)
            let off = self.scroll(p).offset();
            let margin = if moving || p != front { 0 } else { 1 };
            let last = (self.page_h(p).max(vh) - 1) / PIECE + 1;
            let first = (off.div_euclid(PIECE) - margin).max(-1);
            let end = ((off + vh - 1).div_euclid(PIECE) + margin).min(last);
            for k in first..=end {
                want.push((p, k));
            }
        }
        for pc in &mut self.pieces {
            if pc.at.is_some_and(|a| !want.contains(&a)) {
                pc.at = None;
                let _ = self.win.set_rect(pc.win, 0, 0, 0, 0);
                pc.layer = (0, 0, 0, 0);
            }
        }
        for a in want {
            let i = match self.pieces.iter().position(|pc| pc.at == Some(a)) {
                Some(i) => i,
                None => match self.pieces.iter().position(|pc| pc.at.is_none()) {
                    Some(i) => {
                        self.pieces[i].at = Some(a);
                        self.pieces[i].stale = true;
                        let _ = self.win.set_rect(self.pieces[i].win, 0, top, w as u32, vh as u32);
                        i
                    }
                    None => continue,
                },
            };
            let layer = (self.page_x(a.0), top + a.1 * PIECE - self.scroll(a.0).offset(), w as u32, PIECE as u32);
            if self.pieces[i].layer != layer {
                let _ = self.win.set_layer_rect(self.pieces[i].win, layer);
                self.pieces[i].layer = layer;
            }
            if self.pieces[i].stale {
                let l = match a.0 {
                    Page::Start => self.draw_start_piece(a.1),
                    Page::Apps => self.draw_apps_piece(a.1),
                };
                let _ = self.win.draw(self.pieces[i].win, &l, false);
                self.pieces[i].stale = false;
            }
        }
        self.place_held();
    }

    /// Start's strip `k`: the page's dark with the tiles left open (the wallpaper under them), each tile's tint, letter and name.
    fn draw_start_piece(&self, k: i32) -> CommandList {
        let t = th();
        let w = self.size.0;
        let gr = self.grid();
        let y0 = k * PIECE;
        let band = Rect::new(0, y0, w, PIECE);
        let mut l = CommandList::new();
        let local = |r: Rect| Rect::new(r.x, r.y - y0, r.w, r.h);
        let holes: Vec<Rect> = self.rects.iter().enumerate().filter(|(i, _)| Some(*i) != self.edit).map(|(_, r)| local(*r)).collect();
        fill_except(&mut l, local(band), &holes, BG);
        for (i, r) in self.rects.iter().enumerate() {
            if Some(i) == self.edit || r.bottom() <= y0 || r.y >= y0 + PIECE {
                continue;
            }
            let r = local(*r);
            let _ = l.fill_round(r, 0, t.accent, TILE_TINT);
            self.tile_face(&mut l, r, self.tiles[i]);
            if self.lit == Some(Lit::Tile(i)) {
                // (pressed: the page's dark closes in round it, so it looks pushed in)
                frame(&mut l, r, (r.w.min(r.h) / 20).max(6), BG, 255);
            }
            if self.edit.is_some() {
                let _ = l.fill_blend(r, BG, 140);
            }
        }
        let a = self.all_apps_rect();
        if a.bottom() > y0 && a.y < y0 + PIECE {
            let a = local(a);
            let alpha = if self.lit == Some(Lit::AllApps) { 150 } else { 255 };
            let b = ui::bounds(FaceId::Body, "all apps");
            let ah = b.h;
            text(&mut l, a.x + a.w - b.w - ah * 2, a.y + (a.h - b.h) / 2, FaceId::Body, INK, alpha, "all apps");
            let (cx, cy) = (a.x + a.w - ah / 2, a.y + a.h / 2);
            let lw = (ah / 10).max(3);
            stroke(&mut l, cx - ah, cy, cx, cy, lw, INK);
            stroke(&mut l, cx, cy, cx - ah / 2, cy - ah / 2, lw, INK);
            stroke(&mut l, cx, cy, cx - ah / 2, cy + ah / 2, lw, INK);
        }
        let _ = gr;
        l
    }

    /// A tile's letter (the app's first, as apps have no images yet) and, unless small, its name at the bottom left.
    fn tile_face(&self, l: &mut CommandList, r: Rect, tile: Tile) {
        let name = app_name(tile.app);
        let first: String = name.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
        let face = if tile.size == Size::Small { FaceId::Large } else { FaceId::Display };
        centred(l, Rect::new(r.x, r.y, r.w, r.h * 9 / 10), face, INK, 255, &first);
        if tile.size != Size::Small {
            let b = ui::bounds(FaceId::Caption, name);
            let pad = (r.w / 24).max(10);
            text(l, r.x + pad, r.y + r.h - b.h - pad, FaceId::Caption, INK, 255, name);
        }
    }

    /// The app list's strip `k`: dark, with the letters' squares and the apps' squares cut out as the tiles are (the blurred wallpaper shows through, under the accent's tint), and the names.
    fn draw_apps_piece(&self, k: i32) -> CommandList {
        let t = th();
        let w = self.size.0;
        let m = w / 24;
        let rh = self.row_h();
        let side = rh - 2 * (rh / 10);
        let y0 = k * PIECE;
        let mut l = CommandList::new();
        let square = |y: i32| Rect::new(m, y + (rh - side) / 2, side, side);
        // a letter's outline: four bars round its square, the inside stays dark
        let bar = (side / 14).max(4);
        let ring = |sq: Rect| [Rect::new(sq.x, sq.y, sq.w, bar), Rect::new(sq.x, sq.bottom() - bar, sq.w, bar), Rect::new(sq.x, sq.y + bar, bar, sq.h - 2 * bar), Rect::new(sq.right() - bar, sq.y + bar, bar, sq.h - 2 * bar)];
        let mut holes: Vec<Rect> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let y = self.rows_top() + i as i32 * rh - y0;
            if y + rh <= 0 || y >= PIECE {
                continue;
            }
            match row {
                Row::Letter(_) => holes.extend(ring(square(y))),
                Row::App(_) => holes.push(square(y)),
            }
        }
        fill_except(&mut l, Rect::new(0, 0, w, PIECE), &holes, BG);
        for (i, row) in self.rows.iter().enumerate() {
            let y = self.rows_top() + i as i32 * rh - y0;
            if y + rh <= 0 || y >= PIECE {
                continue;
            }
            let sq = square(y);
            let lit = self.lit == Some(Lit::Row(i));
            let alpha = if lit { 150 } else { 255 };
            match *row {
                Row::Letter(c) => {
                    let mut b = [0u8; 4];
                    // (the outline shows the blurred wallpaper, under twice a tile's tint: a thin bar needs more to be seen)
                    for bar in ring(sq) {
                        let _ = l.fill_round(bar, 0, t.accent, TILE_TINT * 2);
                    }
                    let s = c.encode_utf8(&mut b);
                    let bb = ui::bounds(FaceId::Title, "a");
                    text(&mut l, sq.x + side / 8, sq.y + side - bb.h - side / 8, FaceId::Title, INK, alpha, s);
                }
                Row::App(a) => {
                    let _ = l.fill_round(sq, 0, t.accent, TILE_TINT);
                    let name = app_name(a);
                    let first: String = name.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
                    centred(&mut l, sq, FaceId::Title, INK, 255, &first);
                    let b = ui::bounds(FaceId::Title, name);
                    text(&mut l, m + side + m, y + (rh - b.h) / 2, FaceId::Title, INK, alpha, name);
                }
            }
            if lit {
                // (pressed: an app's square is closed in by the page's dark, as a tile is; a letter's outline dims)
                match row {
                    Row::App(_) => frame(&mut l, sq, (side / 12).max(4), BG, 255),
                    Row::Letter(_) => ring(sq).iter().for_each(|b| {
                        let _ = l.fill_blend(*b, BG, 140);
                    }),
                }
            }
        }
        l
    }

    /// The edit buttons of a tile drawn at `r`: unpin at the top right, the size at the bottom right (both stick out a quarter of a button).
    fn button_side(&self) -> i32 {
        (self.grid().cell * 2 / 5).clamp(48, 120)
    }
    fn edit_buttons(&self, r: Rect) -> (Rect, Rect) {
        let b = self.button_side();
        (Rect::new(r.x + r.w - b * 3 / 4, r.y - b / 4, b, b), Rect::new(r.x + r.w - b * 3 / 4, r.y + r.h - b * 3 / 4, b, b))
    }

    /// Where the tile picked up shows (view coordinates): its place, or where the finger holds it.
    fn held_rect(&self) -> Option<Rect> {
        let e = self.edit?;
        let r = self.rects[e];
        Some(match self.held_at {
            Some((x, y)) => Rect::new(x, y, r.w, r.h),
            None => Rect::new(r.x + self.page_x(Page::Start), r.y - self.start_scroll.offset(), r.w, r.h),
        })
    }

    /// The tile picked up: a window of its own (drawn when it is picked up or changes size), its layer moved with the finger or the scroll.
    fn place_held(&mut self) {
        let top = self.top();
        let (w, vh) = self.view();
        match self.held_rect() {
            Some(r) => {
                let b = self.button_side();
                let layer = (r.x, top + r.y - b / 4, (r.w + b / 4) as u32, (r.h + b / 2) as u32);
                if self.held_layer != Some(layer) {
                    if self.held_layer.is_none_or(|l| (l.2, l.3) != (layer.2, layer.3)) {
                        let _ = self.win.set_rect(self.held, 0, top, w as u32, vh as u32);
                    }
                    let _ = self.win.set_layer_rect(self.held, layer);
                    self.held_layer = Some(layer);
                }
            }
            None => {
                if self.held_layer.take().is_some() {
                    let _ = self.win.set_rect(self.held, 0, 0, 0, 0);
                }
            }
        }
    }

    fn draw_held(&mut self) {
        let Some(e) = self.edit else { return };
        let t = th();
        let r0 = self.rects[e];
        let b = self.button_side();
        let r = Rect::new(0, b / 4, r0.w, r0.h);
        let mut l = CommandList::new();
        let _ = l.fill_round(r, 0, t.accent, TILE_TINT + 40);
        self.tile_face(&mut l, r, self.tiles[e]);
        let (unpin, resize) = self.edit_buttons(r);
        for bt in [unpin, resize] {
            let _ = l.fill_round(bt, 0, INK, 255);
            frame(&mut l, bt, 3, BG, 255);
        }
        let k = unpin.w / 4;
        let lw = (unpin.w / 14).max(3);
        stroke(&mut l, unpin.x + k, unpin.y + k, unpin.right() - k, unpin.bottom() - k, lw, BG);
        stroke(&mut l, unpin.right() - k, unpin.y + k, unpin.x + k, unpin.bottom() - k, lw, BG);
        let (x0, y0, x1, y1) = (resize.x + k, resize.bottom() - k, resize.right() - k, resize.y + k);
        let hk = k * 2 / 3;
        stroke(&mut l, x0, y0, x1, y1, lw, BG);
        stroke(&mut l, x1, y1, x1 - hk, y1, lw, BG);
        stroke(&mut l, x1, y1, x1, y1 + hk, lw, BG);
        stroke(&mut l, x0, y0, x0 + hk, y0, lw, BG);
        stroke(&mut l, x0, y0, x0, y0 - hk, lw, BG);
        self.held_layer = None;
        self.place_held();
        let _ = self.win.draw(self.held, &l, false);
    }

    /// The letters' grid or the menu, over the app list (a window of its own); none: it goes.
    fn draw_over(&mut self) {
        let (w, vh) = self.view();
        let top = self.top();
        if !self.letters && self.menu.is_none() {
            if self.over_up {
                let _ = self.win.set_rect(self.over, 0, 0, 0, 0);
                self.over_up = false;
            }
            return;
        }
        let t = th();
        let m = w / 24;
        let mut l = CommandList::new();
        if self.letters {
            let have: Vec<char> = self.rows.iter().filter_map(|r| if let Row::Letter(c) = r { Some(*c) } else { None }).collect();
            let _ = l.fill_blend(Rect::new(0, 0, w, vh), BG, 220);
            let (s, g) = self.letter_cell();
            for (k, c) in LETTERS.chars().enumerate() {
                let r = Rect::new(m + (k as i32 % 4) * (s + g), m + (k as i32 / 4) * (s + g), s, s);
                let on = have.contains(&c);
                if on {
                    let _ = l.fill_round(r, 0, t.accent, 255);
                } else {
                    let _ = l.fill_round(r, 0, 0x262626, 255);
                }
                let mut b = [0u8; 4];
                text(&mut l, r.x + g * 2, r.y + r.h - ui::bounds(FaceId::Large, "a").h - g * 2, FaceId::Large, INK, if on { 255 } else { 90 }, c.encode_utf8(&mut b));
            }
        } else if let Some((a, i)) = self.menu {
            let r = self.menu_rect(i);
            let pinned = self.tiles.iter().any(|t| t.app == a);
            let _ = l.fill_round(r, 0, 0x1F1F1F, 255);
            frame(&mut l, r, 2, INK, 255);
            let s = if pinned { "unpin from start" } else { "pin to start" };
            let b = ui::bounds(FaceId::Title, s);
            text(&mut l, r.x + m, r.y + (r.h - b.h) / 2, FaceId::Title, INK, 255, s);
        }
        if !self.over_up {
            let _ = self.win.set_rect(self.over, 0, top, w as u32, vh as u32);
            self.over_up = true;
        }
        let _ = self.win.draw(self.over, &l, false);
    }

    fn letter_cell(&self) -> (i32, i32) {
        let w = self.size.0;
        let m = w / 24;
        let g = (w / 90).max(6);
        ((w - 2 * m - 3 * g) / 4, g)
    }

    fn menu_rect(&self, i: usize) -> Rect {
        let (w, vh) = self.view();
        let m = w / 24;
        let rh = self.row_h();
        let mut y = self.rows_top() + (i as i32 + 1) * rh - self.apps_scroll.offset();
        if y + rh > vh {
            y -= 2 * rh;
        }
        Rect::new(m, y, w - 2 * m, rh)
    }

    fn hit(&self, page: Page, x: i32, y: i32) -> Option<Lit> {
        match page {
            Page::Start => {
                let cy = y + self.start_scroll.offset();
                if let Some(i) = self.rects.iter().position(|r| r.contains(x, cy)) {
                    return Some(Lit::Tile(i));
                }
                self.all_apps_rect().contains(x, cy).then_some(Lit::AllApps)
            }
            Page::Apps => {
                let cy = y + self.apps_scroll.offset() - self.rows_top();
                if cy < 0 || x < 0 || x >= self.size.0 {
                    return None;
                }
                let i = (cy / self.row_h()) as usize;
                (i < self.rows.len()).then_some(Lit::Row(i))
            }
        }
    }

    /// What is lit changed from `a` to `b`: the strips that show either are drawn again.
    fn relight(&mut self, page: Page, a: Option<Lit>, b: Option<Lit>) {
        if a == b {
            return;
        }
        for l in [a, b].into_iter().flatten() {
            match l {
                Lit::Tile(i) => {
                    if let Some(r) = self.rects.get(i).copied() {
                        self.stale_rect(r);
                    }
                }
                Lit::AllApps => {
                    let r = self.all_apps_rect();
                    self.stale_rect(r);
                }
                Lit::Row(i) => {
                    let (y, rh) = (self.rows_top() + i as i32 * self.row_h(), self.row_h());
                    for pc in &mut self.pieces {
                        if let Some((Page::Apps, k)) = pc.at {
                            if y < (k + 1) * PIECE && y + rh > k * PIECE {
                                pc.stale = true;
                            }
                        }
                    }
                }
            }
        }
        let _ = page;
    }

    fn set_lit(&mut self, page: Page, l: Option<Lit>) {
        let was = self.lit;
        self.lit = l;
        self.relight(page, was, l);
    }

    fn launch(&mut self, a: u8) {
        let id = app_id(a);
        match metallium_programs::apps::launch(id) {
            Ok(()) => println!("[start] tap: {id} started"),
            Err(e) => println!("[start] tap: {id} not started ({e:?})"),
        }
    }

    fn view_rect(&self) -> Rect {
        let (w, vh) = self.view();
        Rect::new(0, 0, w, vh)
    }

    fn pick_up(&mut self, i: usize) {
        self.edit = Some(i);
        self.held_at = None;
        self.stale(Some(Page::Start));
        self.draw_held();
    }

    fn leave_edit(&mut self) {
        if self.edit.take().is_some() {
            self.held_at = None;
            self.stale(Some(Page::Start));
            self.save();
        }
    }

    fn pointer(&mut self, page: Page, id: u8, phase: Phase, x: i32, y: i32) {
        let now = ticks();
        let vr = self.view_rect();
        match phase {
            Phase::Down => {
                if let Some(f) = self.finger {
                    if page == Page::Start && f.page == Page::Start && f.id != id && self.second.is_none() && !matches!(f.mode, Mode::Slide(_)) && self.page_x(Page::Start) == 0 {
                        self.begin_pinch(f, id, x, y);
                        self.sync();
                    }
                    return;
                }
                let mut f = Finger { id, page, sx0: x + self.page_x(page), x0: x, y0: y, x, y, t0: now, mode: Mode::Still };
                if let (Page::Start, Some(r)) = (page, self.held_rect()) {
                    let (u, s) = self.edit_buttons(r);
                    if u.contains(x, y) || s.contains(x, y) {
                        self.finger = Some(f);
                        return;
                    }
                    if r.contains(x, y) {
                        f.mode = Mode::Held;
                        self.finger = Some(f);
                        return;
                    }
                }
                let _ = self.scroll_mut(page).pointer(vr, id, Phase::Down, x, y, now);
                let l = self.hit(page, x, y).filter(|_| self.edit.is_none());
                self.set_lit(page, l);
                self.finger = Some(f);
            }
            Phase::Move => {
                if let Some((sid, _, _)) = self.second.filter(|s| s.0 == id) {
                    self.second = Some((sid, x, y));
                    self.pinch_step();
                    self.sync();
                    return;
                }
                let Some(mut f) = self.finger.filter(|f| f.id == id) else { return };
                let (dx, dy) = (x - f.x0, y - f.y0);
                f.x = x;
                f.y = y;
                match f.mode {
                    Mode::Still if dx.abs() > SLOP || dy.abs() > SLOP => {
                        if dx.abs() > dy.abs() && self.edit.is_none() {
                            let _ = self.scroll_mut(page).pointer(vr, id, Phase::Cancel, x, y, now);
                            f.mode = Mode::Slide(self.slide);
                        } else {
                            f.mode = Mode::Scroll;
                            let _ = self.scroll_mut(page).pointer(vr, id, Phase::Move, x, y, now);
                        }
                        self.set_lit(page, None);
                    }
                    Mode::Scroll => {
                        let _ = self.scroll_mut(page).pointer(vr, id, Phase::Move, x, y, now);
                    }
                    Mode::Slide(s0) => {
                        let sdx = x + self.page_x(page) - f.sx0;
                        self.slide = (s0 - sdx).clamp(0, self.view().0);
                        self.slide_to = self.slide;
                    }
                    Mode::Held if dx.abs() > SLOP || dy.abs() > SLOP => {
                        f.mode = Mode::Drag;
                        if let Some(e) = self.edit {
                            let r0 = self.rects[e];
                            self.grab = (f.x0 - r0.x, f.y0 - (r0.y - self.start_scroll.offset()));
                        }
                        self.swap_at = None;
                        self.finger = Some(f);
                        self.drag_to(x, y);
                    }
                    Mode::Drag => {
                        self.finger = Some(f);
                        self.drag_to(x, y);
                    }
                    _ => {}
                }
                self.finger = Some(f);
                if self.second.is_some() {
                    self.pinch_step();
                }
            }
            Phase::Up | Phase::Cancel => {
                if self.second.is_some_and(|s| s.0 == id) {
                    self.end_pinch();
                    self.sync();
                    return;
                }
                let Some(f) = self.finger.filter(|f| f.id == id) else { return };
                self.finger = None;
                self.end_pinch();
                let lit = self.lit;
                self.set_lit(page, None);
                match f.mode {
                    Mode::Still => {
                        let _ = self.scroll_mut(page).pointer(vr, id, Phase::Cancel, x, y, now);
                        if phase == Phase::Up {
                            self.tap(page, x, y, lit);
                        }
                    }
                    Mode::Scroll => {
                        let _ = self.scroll_mut(page).pointer(vr, id, phase, x, y, now);
                    }
                    Mode::Slide(s0) => {
                        let w = self.view().0;
                        let d = s0 - (x + self.page_x(page) - f.sx0);
                        self.slide = d.clamp(0, w);
                        self.slide_to = if d - s0 > w / 5 { w } else if s0 - d > w / 5 { 0 } else { s0 };
                    }
                    Mode::Drag => {
                        self.held_at = None;
                        self.save();
                    }
                    Mode::Held | Mode::Done => {}
                }
            }
            Phase::Hover => {}
        }
        self.sync();
    }

    /// A second finger came down: a pinch on the tile under both (or under either), the first finger's scroll or drag is over.
    fn begin_pinch(&mut self, f: Finger, id: u8, x: i32, y: i32) {
        let vr = self.view_rect();
        let _ = self.scroll_mut(Page::Start).pointer(vr, f.id, Phase::Cancel, f.x, f.y, ticks());
        self.set_lit(Page::Start, None);
        self.held_at = None;
        self.finger = Some(Finger { mode: Mode::Done, ..f });
        self.second = Some((id, x, y));
        let off = self.start_scroll.offset();
        let tile = [((f.x + x) / 2, (f.y + y) / 2 + off), (f.x, f.y + off), (x, y + off)]
            .iter()
            .find_map(|&(px, py)| self.rects.iter().position(|r| r.contains(px, py)))
            .filter(|&i| i < self.tiles.len());
        self.pinch = tile.map(|tile| Pinch { tile, d2: self.pinch_dist(f.x, f.y, x, y) });
    }

    /// The squared distance between the fingers, at least half a cell (so two fingers almost together do not change a tile at the slightest move).
    fn pinch_dist(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> i64 {
        let (dx, dy) = ((x0 - x1) as i64, (y0 - y1) as i64);
        let min = (self.grid().cell / 2) as i64;
        (dx * dx + dy * dy).max(min * min)
    }

    /// The fingers moved: a third wider than where the last step was made grows the tile one size, a quarter narrower makes it smaller.
    fn pinch_step(&mut self) {
        let (Some(f), Some((_, sx, sy)), Some(p)) = (self.finger, self.second, self.pinch) else { return };
        if p.tile >= self.tiles.len() {
            return;
        }
        let d2 = self.pinch_dist(f.x, f.y, sx, sy);
        let (grow, shrink) = (d2 * 100 > p.d2 * 169, d2 * 169 < p.d2 * 100);
        if !grow && !shrink {
            return;
        }
        self.pinch = Some(Pinch { d2, ..p });
        let from = self.tiles[p.tile].size;
        let to = match (from, grow) {
            (Size::Small, true) => Size::Medium,
            (Size::Medium, true) => Size::Wide,
            (Size::Wide, false) => Size::Medium,
            (Size::Medium, false) => Size::Small,
            (s, _) => s,
        };
        if to == from {
            return;
        }
        self.tiles[p.tile].size = to;
        self.repack();
        self.stale(Some(Page::Start));
        if self.edit == Some(p.tile) {
            self.draw_held();
        }
        let _ = self.win.vibrate(12, 50);
    }

    fn end_pinch(&mut self) {
        if self.second.take().is_some() {
            self.pinch = None;
            self.save();
        }
    }

    fn drag_to(&mut self, x: i32, y: i32) {
        let Some(e) = self.edit else { return };
        let off = self.start_scroll.offset();
        let grab = self.grab;
        self.held_at = Some((x - grab.0, y - grab.1));
        let cy = y + off;
        // After a swap the tiles pack again, so the finger may sit on yet another tile: wait until it has moved on before the next swap.
        let calm = self.swap_at.is_none_or(|(sx, sy)| {
            let d = self.grid().cell / 3;
            (x - sx).abs() > d || (cy - sy).abs() > d
        });
        if !calm {
            return;
        }
        // The tile under the middle of the one in hand, so the swap happens as the held tile covers its neighbour.
        let (px, py) = (x - grab.0 + self.rects[e].w / 2, cy - grab.1 + self.rects[e].h / 2);
        if let Some(j) = self.rects.iter().position(|r| r.contains(px, py)).filter(|&j| j != e) {
            let t = self.tiles.remove(e);
            self.tiles.insert(j, t);
            self.edit = Some(j);
            self.repack();
            self.stale(Some(Page::Start));
            self.swap_at = Some((x, cy));
        }
    }

    fn tap(&mut self, page: Page, x: i32, y: i32, lit: Option<Lit>) {
        match page {
            Page::Start => {
                if let Some(r) = self.held_rect() {
                    let e = self.edit.unwrap_or(0);
                    let (unpin, resize) = self.edit_buttons(r);
                    if unpin.contains(x, y) {
                        let t = self.tiles.remove(e);
                        println!("[start] {} unpinned", app_id(t.app));
                        self.edit = None;
                        self.repack();
                        self.stale(Some(Page::Start));
                        self.save();
                    } else if resize.contains(x, y) {
                        self.tiles[e].size = self.tiles[e].size.next();
                        self.repack();
                        self.stale(Some(Page::Start));
                        self.draw_held();
                        self.save();
                    } else if let Some(Lit::Tile(i)) = self.hit(page, x, y) {
                        self.pick_up(i);
                    } else {
                        self.leave_edit();
                    }
                    return;
                }
                match lit {
                    Some(Lit::Tile(i)) if i < self.tiles.len() => self.launch(self.tiles[i].app),
                    Some(Lit::AllApps) => self.slide_to = self.view().0,
                    _ => {}
                }
            }
            Page::Apps => match lit.and_then(|l| if let Lit::Row(i) = l { self.rows.get(i).copied() } else { None }) {
                Some(Row::App(a)) => self.launch(a),
                Some(Row::Letter(_)) => {
                    self.letters = true;
                    self.draw_over();
                }
                None => {}
            },
        }
    }

    /// A finger on the letters' grid or the menu: a tap there chooses, anywhere else closes it.
    fn over_pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) {
        match phase {
            Phase::Down if self.finger.is_none() => {
                self.finger = Some(Finger { id, page: Page::Apps, sx0: x, x0: x, y0: y, x, y, t0: ticks(), mode: Mode::Done });
            }
            Phase::Up | Phase::Cancel => {
                let Some(f) = self.finger.filter(|f| f.id == id) else { return };
                self.finger = None;
                if phase == Phase::Cancel || (x - f.x0).abs() > SLOP || (y - f.y0).abs() > SLOP {
                    return;
                }
                if self.letters {
                    self.letters = false;
                    let m = self.size.0 / 24;
                    let (s, g) = self.letter_cell();
                    let (col, row) = ((x - m) / (s + g), (y - m) / (s + g));
                    if x >= m && y >= m && (0..4).contains(&col) {
                        if let Some(c) = LETTERS.chars().nth((row * 4 + col) as usize) {
                            if let Some(i) = self.rows.iter().position(|r| *r == Row::Letter(c)) {
                                let y = self.rows_top() + i as i32 * self.row_h();
                                let vh = self.view().1;
                                self.apps_scroll.reveal(y, vh);
                            }
                        }
                    }
                } else if let Some((a, i)) = self.menu.take() {
                    if self.menu_rect(i).contains(x, y) {
                        self.toggle_pin(a);
                    }
                }
                self.draw_over();
                self.sync();
            }
            _ => {}
        }
    }

    fn toggle_pin(&mut self, a: u8) {
        if let Some(i) = self.tiles.iter().position(|t| t.app == a) {
            self.tiles.remove(i);
            println!("[start] {} unpinned", app_id(a));
            self.repack();
        } else {
            self.tiles.push(Tile { app: a, size: Size::Medium });
            println!("[start] {} pinned", app_id(a));
            self.repack();
            if let Some(r) = self.rects.last().copied() {
                let g = self.grid().g;
                self.start_scroll.reveal(r.y, r.h + g);
            }
            self.slide_to = 0;
        }
        self.stale(Some(Page::Start));
        self.save();
    }

    fn long_press(&mut self, f: Finger) {
        let vr = self.view_rect();
        let _ = self.scroll_mut(f.page).pointer(vr, f.id, Phase::Cancel, f.x, f.y, ticks());
        self.set_lit(f.page, None);
        match (f.page, self.hit(f.page, f.x0, f.y0)) {
            (Page::Start, Some(Lit::Tile(i))) if self.edit.is_none() => {
                self.pick_up(i);
                self.finger = Some(Finger { mode: Mode::Held, ..f });
                let _ = self.win.vibrate(20, 70);
            }
            (Page::Apps, Some(Lit::Row(i))) => {
                self.finger = Some(Finger { mode: Mode::Done, ..f });
                if let Some(Row::App(a)) = self.rows.get(i).copied() {
                    self.menu = Some((a, i));
                    let _ = self.win.vibrate(20, 70);
                    self.draw_over();
                }
            }
            _ => self.finger = Some(Finger { mode: Mode::Done, ..f }),
        }
        self.sync();
    }

    /// One tick: the scrolls and the slide move the strips (only their layers), a long press, and a tile held near an edge scrolls start under it.
    fn step(&mut self) {
        let now = ticks();
        let mut moved = false;
        for p in [Page::Start, Page::Apps] {
            let s = self.scroll_mut(p);
            if s.moving(now) {
                let off = s.offset();
                s.update(now);
                moved |= s.offset() != off;
            }
        }
        if self.slide != self.slide_to && !matches!(self.finger, Some(Finger { mode: Mode::Slide(_), .. })) {
            let d = self.slide_to - self.slide;
            self.slide += if d.abs() < 6 { d } else { d / 4 };
            moved = true;
            if self.slide == self.slide_to {
                if self.front() == Page::Start {
                    self.menu = None;
                    self.letters = false;
                    self.draw_over();
                } else {
                    self.leave_edit();
                }
            }
        }
        if let Some(f) = self.finger {
            if f.mode == Mode::Still && now.saturating_sub(f.t0) >= HOLD_TICKS {
                self.long_press(f);
            }
            if f.mode == Mode::Drag {
                let vh = self.view().1;
                let edge = vh / 10;
                let off = self.start_scroll.offset();
                if f.y > vh - edge {
                    self.start_scroll.reveal(off + vh, 12);
                } else if f.y < edge {
                    self.start_scroll.reveal((off - 12).max(0), 1);
                }
                if self.start_scroll.offset() != off {
                    self.drag_to(f.x, f.y);
                    moved = true;
                }
            }
        }
        if moved {
            self.sync();
        }
    }

    fn busy(&self) -> bool {
        let now = ticks();
        self.finger.is_some() || self.slide != self.slide_to || self.start_scroll.moving(now) || self.apps_scroll.moving(now)
    }

    /// Back or home while start is up: what is open closes, then the app list goes back to start, and start to its top.
    fn close(&mut self) {
        if self.letters || self.menu.is_some() {
            self.letters = false;
            self.menu = None;
            self.draw_over();
        } else if self.edit.is_some() {
            self.leave_edit();
        } else if self.front() == Page::Apps {
            self.slide_to = 0;
        } else if self.start_scroll.offset() != 0 {
            self.start_scroll = Scroll::new();
            self.repack();
        }
        self.sync();
    }

    /// The photo, blurred as the look says, to the wallpaper window: when the blur differs from the one it was sent with.
    fn upload_photo(&mut self) {
        let blur = th().blur;
        if self.photo_blur == Some(blur) {
            return;
        }
        let Some(px) = self.photo.as_ref() else { return };
        let t0 = ticks();
        let img = blurred(px, blur, self.size.0);
        match self.win.upload_image(self.wall, PHOTO_ID, PHOTO_W, PHOTO_H, &img) {
            Ok(()) => {
                self.photo_blur = Some(blur);
                println!("[start] wallpaper blurred {blur} and uploaded in {} ticks", ticks() - t0);
            }
            Err(e) => println!("[start] wallpaper not uploaded: {e:?}"),
        }
    }

    /// Everything again: the size or the look changed.
    fn layout(&mut self) {
        let (w, h) = self.size;
        let _ = self.win.set_rect(self.wall, 0, 0, w as u32, h as u32);
        self.upload_photo();
        let _ = self.win.draw(self.wall, &wallpaper(w, h), false);
        let (vw, vh) = self.view();
        let _ = self.win.set_rect(self.touch, 0, self.top(), vw as u32, vh as u32);
        let _ = self.win.draw(self.touch, &CommandList::new(), false);
        self.rows = app_rows();
        self.repack();
        self.edit = None;
        self.held_at = None;
        self.second = None;
        self.pinch = None;
        self.slide = if self.slide_to > 0 { self.view().0 } else { 0 };
        self.slide_to = self.slide;
        for pc in &mut self.pieces {
            pc.at = None;
            pc.layer = (0, 0, 0, 0);
            let _ = self.win.set_rect(pc.win, 0, 0, 0, 0);
        }
        self.draw_over();
        self.sync();
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Close { .. } => self.close(),
            Event::Configure { window, w: cw, h: ch, .. } if window == self.wall.0 => {
                let mut again = false;
                if (cw as i32, ch as i32) != self.size && cw > 0 {
                    self.size = (cw as i32, ch as i32);
                    again = true;
                }
                if let Ok(t) = self.win.theme() {
                    if Some(t) != *THEME.lock() {
                        println!("[start] a new look");
                        *THEME.lock() = Some(t);
                        again = true;
                    }
                }
                if again {
                    self.layout();
                }
            }
            Event::Pointer { window, id, phase, x, y } => {
                let top = self.top();
                if window == self.over.0 {
                    self.over_pointer(id, phase, x, y);
                } else if window == self.held.0 {
                    // (the tile picked up: its picture's coordinates, from its layer's corner)
                    if let Some(l) = self.held_layer {
                        self.pointer(Page::Start, id, phase, x + l.0, y + l.1 - top);
                    }
                } else if window == self.touch.0 {
                    let under = if x >= self.page_x(Page::Apps) { Page::Apps } else { Page::Start };
                    let page = self.finger.filter(|f| f.id == id).map_or(under, |f| f.page);
                    self.pointer(page, id, phase, x - self.page_x(page), y);
                } else if let Some(pc) = self.pieces.iter().find(|pc| pc.win.0 == window) {
                    // (every strip's window has the same rectangle, the view: the service gives a touch to the top one, which may be a strip of the other page,
                    // parked beside the screen. The page is the one under the finger on the screen, not the strip's)
                    let l = pc.layer;
                    let (sx, sy) = (x + l.0, y + l.1);
                    let under = if sx >= self.page_x(Page::Apps) { Page::Apps } else { Page::Start };
                    let page = self.finger.filter(|f| f.id == id).map_or(under, |f| f.page);
                    self.pointer(page, id, phase, sx - self.page_x(page), sy - top);
                } else if window == self.wall.0 {
                    let page = self.finger.filter(|f| f.id == id).map_or(self.front(), |f| f.page);
                    let x = x - self.page_x(page);
                    self.pointer(page, id, phase, x, y - top);
                }
            }
            _ => {}
        }
    }

    fn refresh(&mut self) {
        match refresh_apps() {
            Some(true) => {
                self.tiles.retain(|t| app_present(t.app));
                self.edit = None;
                self.menu = None;
                self.rows = app_rows();
                self.repack();
                self.stale(None);
                self.save();
                self.draw_over();
                self.sync();
                println!("[start] apps: {}", present_apps().iter().map(|&a| app_id(a)).collect::<Vec<_>>().join(", "));
            }
            Some(false) => {}
            None => println!("[start] the program manager did not list the apps"),
        }
    }

    fn save(&self) {
        let mut t = String::from("v 1\n");
        for tile in &self.tiles {
            t.push_str(&format!("t {} {}\n", app_id(tile.app), tile.size.code()));
        }
        if fs::write(LAYOUT_PATH, t.as_bytes()).is_err() {
            println!("[start] layout not saved");
        }
    }

    fn load(&mut self) -> bool {
        let Ok(t) = fs::read_to_string(LAYOUT_PATH) else { return false };
        self.tiles.clear();
        for line in t.lines() {
            let mut w = line.split(' ');
            if w.next() != Some("t") {
                continue;
            }
            let (Some(id), Some(size)) = (w.next(), w.next().and_then(Size::parse)) else { continue };
            if let Some(a) = intern(id) {
                if !self.tiles.iter().any(|t| t.app == a) {
                    self.tiles.push(Tile { app: a, size });
                }
            }
        }
        true
    }
}

/// Connect and make the windows (the wallpaper, the strips, the tile picked up, the letters and the menu: made in that order, which is how they stack); `None` while the
/// window service is not up yet or has not made this program the launcher.
fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    *THEME.lock() = Some(win.theme().unwrap_or_default());
    let (sw, sh) = win.screen();
    let mut made: Vec<Window> = Vec::new();
    let mut ok = true;
    let wall = win.create(Kind::Wallpaper, (0, 0), None).ok()?;
    for _ in 0..POOL + 3 {
        match win.create(Kind::Home, (sw, PIECE as u32), None) {
            Ok(w) => made.push(w),
            Err(_) => ok = false,
        }
    }
    if !ok {
        for w in core::iter::once(wall).chain(made) {
            win.destroy(w);
        }
        return None;
    }
    let _ = win.set_title(wall, "Wallpaper");
    for &w in &made {
        let _ = win.set_rect(w, 0, 0, 0, 0);
    }
    let over = made.pop()?;
    let held = made.pop()?;
    let touch = made.pop()?;
    let _ = win.set_title(touch, "Start touch");
    let _ = win.set_title(over, "Start menu");
    let _ = win.set_title(held, "Tile in hand");
    for &w in &made {
        let _ = win.set_title(w, "Start");
    }
    let pieces = made.into_iter().map(|win| Piece { win, at: None, layer: (0, 0, 0, 0), stale: true }).collect();
    let mut ui = Ui {
        win,
        wall,
        photo: None,
        photo_blur: None,
        touch,
        pieces,
        held,
        over,
        held_layer: None,
        over_up: false,
        size: (sw as i32, sh as i32),
        tiles: Vec::new(),
        rects: Vec::new(),
        content_h: 0,
        rows: Vec::new(),
        start_scroll: Scroll::new(),
        apps_scroll: Scroll::new(),
        slide: 0,
        slide_to: 0,
        finger: None,
        lit: None,
        edit: None,
        held_at: None,
        grab: (0, 0),
        swap_at: None,
        second: None,
        pinch: None,
        menu: None,
        letters: false,
    };
    let _ = refresh_apps();
    if ui.load() {
        ui.tiles.retain(|t| app_present(t.app));
    } else {
        // the first start: every installed app pinned as a medium tile, Settings first
        let mut apps = present_apps();
        apps.sort_by_key(|&a| app_id(a) != "settings");
        ui.tiles = apps.into_iter().map(|app| Tile { app, size: Size::Medium }).collect();
    }
    ui.save();
    Some((win, ui))
}

impl UIAbility for Start {
    fn on_create(&mut self, ctx: &AppContext) {
        ctx.spawn(async move {
            let (win, mut ui) = loop {
                match setup() {
                    Some(x) => break x,
                    None => async_rt::sleep(30).await,
                }
            };
            ui.photo = photo_bytes();
            if ui.photo.is_none() {
                println!("[start] no wallpaper file");
            }
            ui.layout();
            println!("[start] up; {} tiles; apps: {}", ui.tiles.len(), present_apps().iter().map(|&a| app_id(a)).collect::<Vec<_>>().join(", "));
            let mut listed = ticks();
            loop {
                let busy = ui.busy();
                if let Ok(e) = timeout(if busy { 1 } else { 10 }, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.step();
                if !ui.busy() && ui.edit.is_none() && ticks().saturating_sub(listed) >= 200 {
                    listed = ticks();
                    ui.refresh();
                }
            }
        });
    }
}

metallium_app!(Start);
