//! home: the home screen (the launcher, `role = launcher`) on the window service: the photo wallpaper (an image uploaded to the service), three pages that slide sideways (a clock widget and icons,
//! glass cards, more icons), a dock with the page dots, and the app drawer that rises from the dock (a kept glass picture the compositor shows more or less of, like the shade). The pages and the dock
//! are under the apps; the drawer is the launcher's one overlay. The status bar and the shade are `systemui`'s.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, vec::Vec};
use metallium_draw::{CommandList, FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::*;
use metallium_window::os::Windows;
use metallium_window::proto::{Event, GlassSpec, Kind, Phase};
use metallium_window::Window;

#[derive(Default)]
struct Home;

/// The photo, 540 x 1170, three bytes a pixel (made from the user's picture, cropped to the phone's shape): a data file of the desktop (`os/share/`), not part of the program.
const PHOTO_PATH: &str = "/system/usr/share/desktop/wallpaper.rgb";
const PHOTO_W: i32 = 540;
const PHOTO_H: i32 = 1170;
const PHOTO_ID: u32 = 1;

fn photo_pixels() -> Option<Vec<u32>> {
    let bytes = fs::read(PHOTO_PATH).ok().filter(|b| b.len() == (PHOTO_W * PHOTO_H * 3) as usize)?;
    Some(bytes.chunks_exact(3).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect())
}

/// The photo scaled to cover the screen, centred (what does not fit is cut off at the window's edge).
fn wallpaper(w: i32, h: i32) -> CommandList {
    let mut l = CommandList::new();
    let (sw, sh) = if w * PHOTO_H >= h * PHOTO_W { (w, w * PHOTO_H / PHOTO_W) } else { (h * PHOTO_W / PHOTO_H, h) };
    let _ = l.gradient_v(Rect::new(0, 0, w, h), 0x0B0F2A, 0x05060F);
    let _ = l.push_clip(Rect::new(0, 0, w, h));
    let _ = l.blit_scaled(ImageId(PHOTO_ID), Rect::new((w - sw) / 2, (h - sh) / 2, sw, sh), 0, 255);
    let _ = l.pop_clip();
    l
}

/// The seconds since boot (the machine has no clock to read here yet), as the system UI shows them too.
fn clock() -> (i64, i64) {
    let s = (ticks() / 100) as i64;
    ((s / 3600) % 24, (s / 60) % 60)
}

const PAGES: usize = 3;
/// The strip of the dock's window above the pill: the page dots.
const DOTS: i32 = 44;

const ALL_APPS: [(&str, u32); 16] = [
    ("Phone", 0x2EC4B6),
    ("Messages", 0x3A86FF),
    ("Camera", 0xFB5607),
    ("Photos", 0xFFB703),
    ("Music", 0xFF006E),
    ("Files", 0x8338EC),
    ("Maps", 0x06D6A0),
    ("Settings", 0x8D99AE),
    ("Clock", 0xEF476F),
    ("Calendar", 0x118AB2),
    ("Notes", 0xFFD166),
    ("Browser", 0x4CC9F0),
    ("Weather", 0x48CAE4),
    ("Mail", 0x7209B7),
    ("Wallet", 0x2A9D8F),
    ("Contacts", 0xF77F00),
];

/// Icons in a grid inside `r` (a rectangle of the list's own coordinates): a rounded square and its name under it. `pressed` is drawn smaller.
fn icons(l: &mut CommandList, r: Rect, cols: i32, apps: &[(&str, u32)], pressed: Option<usize>) {
    let rows = (apps.len() as i32 + cols - 1) / cols;
    let (cw, ch) = (r.w / cols, r.h / rows.max(1));
    // (the icon leaves room for its name under it, in a cell of any shape)
    let s = cw.min(ch) * 6 / 10;
    for (i, (name, c)) in apps.iter().enumerate() {
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let size = if pressed == Some(i) { s - 10 } else { s };
        let (x, y) = (r.x + col * cw + (cw - size) / 2, r.y + row * ch + (ch - s) / 4 + (s - size) / 2);
        let _ = l.fill_round(Rect::new(x, y, size, size), size / 4, *c, 255);
        let _ = l.label(r.x + col * cw + cw / 2 - (name.len() as i32) * 7, y + s + 18 + (s - size) / 2, FaceId::Title, 0xFFFFFF, 240, name);
    }
}

fn glass_card(_radius_div: i32, r: Rect) -> GlassSpec {
    // (the blur look of the shade: no rim, no refraction, no highlight; the GPU shades it in a few milliseconds)
    GlassSpec { radius: (r.h / 6).min(255) as u8, blur: 28, tint: 0x0B1020, tint_alpha: 70, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 }
}

/// Where the pieces of page `p` sit, in the page window's own coordinates (the window starts under the status bar): the glass cards, and the icon grid if it has one.
struct PageGeometry {
    cards: Vec<Rect>,
    grid: Option<Rect>,
}

fn page_geometry(p: usize, w: i32, sh: i32, top: i32) -> PageGeometry {
    let (cw, gap) = (w * 9 / 10, sh / 50);
    let x = w / 20;
    match p {
        0 => PageGeometry { cards: Vec::from([Rect::new(x, sh / 40, cw, sh / 7)]), grid: Some(Rect::new(x, sh * 3 / 10 - top, cw, sh * 2 / 5)) },
        1 => {
            let a = Rect::new(x, sh / 40, cw, (sh / 6).max(170));
            let b = Rect::new(x, a.bottom() + gap, cw, (sh / 8).max(160));
            let c = Rect::new(x, b.bottom() + gap, cw, (sh / 8).max(160));
            PageGeometry { cards: Vec::from([a, b, c]), grid: None }
        }
        _ => PageGeometry { cards: Vec::new(), grid: Some(Rect::new(x, sh / 12, cw, sh * 2 / 5)) },
    }
}

/// The strip of the page area a page's window covers (top, height, in the page area's coordinates): just its grid of icons, so that moving the window by hand costs the compositor
/// that much and not the whole page (a page without icons keeps a token strip).
fn page_band(p: usize, w: i32, sh: i32, top: i32) -> (i32, i32) {
    match page_geometry(p, w, sh, top).grid {
        Some(g) => ((g.y - 24).max(0), g.h + 48),
        None => (0, 8),
    }
}

/// What a page's own window draws: its icons (the cards are windows of their own).
fn page_list(p: usize, w: i32, sh: i32, top: i32, pressed: Option<usize>) -> CommandList {
    let mut l = CommandList::new();
    let g = page_geometry(p, w, sh, top);
    if let Some(gr) = g.grid {
        let (y0, _) = page_band(p, w, sh, top);
        icons(&mut l, Rect::new(gr.x, gr.y - y0, gr.w, gr.h), 4, if p == 0 { &ALL_APPS[..8] } else { &ALL_APPS[8..] }, pressed);
    }
    l
}

/// What the card window of page `p` shows, in its own coordinates: the cards of the page are `panes` (also in its coordinates).
fn card_list(p: usize, panes: &[Rect]) -> CommandList {
    let mut l = CommandList::new();
    if p == 0 {
        let r = panes[0];
        let (hh, mm) = clock();
        let _ = l.text(r.x + r.w / 12, r.y + r.h / 7, 7, 0xFFFFFF, 255, &format!("{hh:02}:{mm:02}"));
        let _ = l.label(r.x + r.w / 12, r.y + r.h * 6 / 10, FaceId::Large, 0xFFFFFF, 220, "Metallium-OS");
    } else {
        let texts = [("Weather", "21 C  Clear", "Light wind from the north"), ("Calendar", "Nothing today", "Next: Saturday"), ("Now playing", "Nothing playing", "Open Music to start")];
        for (r, (title, big, small)) in panes.iter().zip(texts) {
            let _ = l.label(r.x + r.w / 14, r.y + r.h / 9, FaceId::Title, 0xFFFFFF, 190, title);
            let _ = l.label(r.x + r.w / 14, r.y + r.h * 3 / 10, FaceId::Display, 0xFFFFFF, 255, big);
            let _ = l.label(r.x + r.w / 14, r.y + r.h * 7 / 10, FaceId::Title, 0xFFFFFF, 190, small);
        }
    }
    l
}

/// The box round the cards of page `p` (in the page's coordinates), and the cards in the box's own; `None` for a page with no cards.
fn card_group(p: usize, w: i32, sh: i32, top: i32) -> Option<(Rect, Vec<Rect>)> {
    let cards = page_geometry(p, w, sh, top).cards;
    let first = *cards.first()?;
    let bbox = cards.iter().fold(first, |a, c| a.union(c));
    Some((bbox, cards.iter().map(|c| Rect::new(c.x - bbox.x, c.y - bbox.y, c.w, c.h)).collect()))
}

/// The dock: the page dots above, the pill with four icons.
fn dock_list(w: i32, h: i32, pressed: Option<usize>, page: usize) -> CommandList {
    let mut l = CommandList::new();
    for i in 0..PAGES {
        let cx = w / 2 + (i as i32 - (PAGES as i32 - 1) / 2) * 36;
        let on = i == page;
        let r = if on { 9 } else { 6 };
        let _ = l.fill_round(Rect::new(cx - r, DOTS / 2 - r, 2 * r, 2 * r), r, 0xFFFFFF, if on { 255 } else { 120 });
    }
    let colors = [0x2EC4B6, 0xFFB703, 0xFB5607, 0x8338EC];
    let ph = h - DOTS;
    let s = ph * 6 / 10;
    for (i, c) in colors.iter().enumerate() {
        let cx = w * (2 * i as i32 + 1) / 8;
        let r = if pressed == Some(i) { s / 2 - 6 } else { s / 2 };
        // (a circle is a rounded square with the biggest radius: that fill is several times faster than a disc, and the dock is drawn again whenever a page slides near it)
        let _ = l.fill_round(Rect::new(cx - r, DOTS + ph / 2 - r, 2 * r, 2 * r), r, *c, 255);
    }
    l
}

/// The drawer's picture, the whole screen (the window shows the part the pull lets through): the title and every app.
fn drawer_list(w: i32, h: i32, bar_h: i32) -> CommandList {
    let mut l = CommandList::new();
    let _ = l.label(w / 12, bar_h + 40, FaceId::Display, 0xFFFFFF, 255, "Apps");
    let cols = if w > h { 8 } else { 4 };
    let top = bar_h + 150;
    icons(&mut l, Rect::new(w / 20, top, w * 9 / 10, (h - top - h / 12).min(((ALL_APPS.len() as i32 + cols - 1) / cols) * (w / cols * 6 / 10 + 120))), cols, &ALL_APPS, None);
    l
}

#[derive(Clone, Copy, PartialEq)]
enum Touch {
    None,
    /// On a page: where the finger went down (screen), the scroll then, and whether it has decided to slide sideways.
    Page { x0: i32, y0: i32, scroll0: i32, sideways: Option<bool>, p: usize },
    /// On the dock or the drawer: where it went down (that window's y), how far the drawer was open then, and whether it has moved.
    Drawer { y0: i32, open0: i32, moved: bool },
}

struct Ui {
    win: Windows,
    wall: Window,
    pages: [Window; PAGES],
    /// The glass cards, each a window of its own that the machine keeps as a picture while the pages slide: (page, number on the page, window, home place on the screen).
    cards: Vec<(usize, Window, Rect)>,
    dock: Window,
    drawer: Window,
    size: (i32, i32),
    bar_h: i32,
    /// How far the pages are slid (pixels from page 0's place; a page is the screen's width), where they are going.
    scroll: i32,
    scroll_to: i32,
    /// How far up the drawer reaches (pixels), where it is going, and the last values sent to the service.
    open: i32,
    open_to: i32,
    sent_open: i32,
    /// Everything that slides as a kept picture: the cards, then the icon strips of the pages that have icons (page, window, home place).
    slides: Vec<(usize, Window, Rect)>,
    sent_cx: Vec<i32>,
    slid: bool,
    placed: bool,
    /// A touch on an icon that has not been shown pressed yet (page, icon, when): a swipe never draws it.
    pending: Option<(usize, usize, u64)>,
    touch: Touch,
    pressed: Option<(usize, usize)>,
    dock_pressed: Option<usize>,
    shown_page: usize,
    minute: i64,
}

impl Ui {
    /// The dock's window: the dots strip over the pill.
    fn dock_rect(&self) -> (i32, i32, i32, i32) {
        let (w, h) = self.size;
        let (dw, dh) = (w * 9 / 10, (h / 11).max(120));
        ((w - dw) / 2, h - dh - h / 40 - DOTS, dw, dh + DOTS)
    }

    fn page_now(&self) -> usize {
        let w = self.size.0.max(1);
        (((self.scroll + w / 2) / w).clamp(0, PAGES as i32 - 1)) as usize
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        self.bar_h = (h / 28).max(40);
        let d = self.dock_rect();
        let _ = self.win.set_rect(self.dock, d.0, d.1, d.2 as u32, d.3 as u32);
        let pill = Rect::new(0, DOTS, d.2, d.3 - DOTS);
        let _ = self.win.set_glass(self.dock, 0, (pill.x, pill.y, pill.w, pill.h), GlassSpec { radius: (pill.h / 3).min(255) as u8, blur: 28, tint: 0x0B1020, tint_alpha: 70, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 });
        for k in 0..self.cards.len() {
            let (p, win, _) = self.cards[k];
            let Some((bbox, panes)) = card_group(p, w, h, self.bar_h) else { continue };
            let home = Rect::new(bbox.x, bbox.y + self.bar_h, bbox.w, bbox.h);
            self.cards[k].2 = home;
            let _ = self.win.set_page(win, k as u8, (home.x, home.y, home.w as u32, home.h as u32));
            for (i, c) in panes.iter().enumerate() {
                let _ = self.win.set_glass(win, i, (c.x, c.y, c.w, c.h), glass_card(0, *c));
            }
        }
        // the icon strips: pages of the pager too (kept with transparency: they have no glass), each at its home place, which is the screen's left edge
        self.slides = self.cards.clone();
        for p in 0..PAGES {
            if page_geometry(p, w, h, self.bar_h).grid.is_none() {
                let _ = self.win.set_rect(self.pages[p], 0, 0, 0, 0);
                continue;
            }
            let (by, bh) = page_band(p, w, h, self.bar_h);
            let home = Rect::new(0, self.bar_h + by, w, bh);
            let _ = self.win.set_page(self.pages[p], self.slides.len() as u8, (home.x, home.y, home.w as u32, home.h as u32));
            self.slides.push((p, self.pages[p], home));
        }
        self.sent_cx = Vec::new();
        self.placed = false;
        // the drawer: its picture is the whole screen (kept by the compositor), blurred and tinted; the window shows the lower `open` rows of it
        let _ = self.win.set_layer_rect(self.drawer, (0, 0, w as u32, h as u32));
        let g = GlassSpec { radius: 0, blur: 36, tint: 0x0B1020, tint_alpha: 120, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 };
        let _ = self.win.set_glass(self.drawer, 0, (0, 0, w, h), g);
        self.sent_open = -1;
        self.place_pages();
        self.place_drawer();
        self.draw_all();
    }

    /// The pages slide: page `p` is `p * width - scroll` from the left (its cards and icon strip are pager pages, shifted by the compositor).
    fn place_pages(&mut self) {
        let w = self.size.0;
        // while the pages slide, the cards and the icon strips are shifted pictures the machine keeps (nothing of them is drawn again); at rest those of the shown page are ordinary
        // windows and the others have no size
        let sideways = matches!(self.touch, Touch::Page { sideways: Some(true), .. });
        if self.scroll % w.max(1) != 0 || sideways {
            if self.sent_cx.len() != self.slides.len() {
                self.sent_cx = alloc::vec![i32::MIN; self.slides.len()];
            }
            for k in 0..self.slides.len() {
                let dx = self.slides[k].0 as i32 * w - self.scroll;
                if self.sent_cx[k] != dx {
                    let _ = self.win.shift_page(self.slides[k].1, Some(dx));
                    self.sent_cx[k] = dx;
                }
            }
            self.slid = true;
            self.placed = true;
        } else if self.slid || !self.placed {
            let cur = (self.scroll / w.max(1)).clamp(0, PAGES as i32 - 1) as usize;
            for k in 0..self.slides.len() {
                let (p, win, home) = self.slides[k];
                if p == cur {
                    let _ = self.win.set_rect(win, home.x, home.y, home.w as u32, home.h as u32);
                } else {
                    let _ = self.win.set_rect(win, 0, 0, 0, 0);
                }
            }
            for k in 0..self.slides.len() {
                let _ = self.win.shift_page(self.slides[k].1, None);
            }
            self.sent_cx = Vec::new();
            self.slid = false;
            self.placed = true;
        }
        let now = self.page_now();
        if now != self.shown_page {
            self.shown_page = now;
            self.draw_dock();
        }
    }

    fn place_drawer(&mut self) {
        if self.open == self.sent_open {
            return;
        }
        self.sent_open = self.open;
        let (w, h) = self.size;
        if self.open < 8 {
            let _ = self.win.set_rect(self.drawer, 0, 0, 0, 0);
        } else {
            let _ = self.win.set_rect(self.drawer, 0, h - self.open, w as u32, self.open as u32);
        }
    }

    fn draw_dock(&mut self) {
        let d = self.dock_rect();
        let _ = self.win.draw(self.dock, &dock_list(d.2, d.3, self.dock_pressed, self.shown_page), false);
    }

    fn draw_page(&mut self, p: usize) {
        let (w, h) = self.size;
        let pressed = self.pressed.filter(|x| x.0 == p).map(|x| x.1);
        let _ = self.win.draw(self.pages[p], &page_list(p, w, h, self.bar_h, pressed), false);
    }

    fn draw_card(&mut self, k: usize) {
        let (w, h) = self.size;
        let (p, win, _) = self.cards[k];
        let Some((_, panes)) = card_group(p, w, h, self.bar_h) else { return };
        let _ = self.win.draw(win, &card_list(p, &panes), false);
    }

    fn draw_all(&mut self) {
        let (w, h) = self.size;
        let _ = self.win.draw(self.wall, &wallpaper(w, h), false);
        for p in 0..PAGES {
            self.draw_page(p);
        }
        for k in 0..self.cards.len() {
            self.draw_card(k);
        }
        self.draw_dock();
        let _ = self.win.draw(self.drawer, &drawer_list(w, h, self.bar_h), false);
    }

    /// One animation step: the pages and the drawer ease towards where they are going.
    fn step(&mut self) -> bool {
        let mut moving = false;
        if let Some((p, i, t)) = self.pending {
            // (shown pressed once the finger has stayed: a swipe starts before that)
            if ticks().saturating_sub(t) >= 6 && matches!(self.touch, Touch::Page { sideways: None, .. }) {
                self.pending = None;
                self.pressed = Some((p, i));
                self.draw_page(p);
            }
        }
        if self.touch == Touch::None || !matches!(self.touch, Touch::Page { sideways: Some(true), .. }) {
            if self.scroll != self.scroll_to {
                let d = self.scroll_to - self.scroll;
                self.scroll += if d.abs() <= 6 { d } else { d / 3 };
                self.place_pages();
                moving = true;
            }
        }
        if !matches!(self.touch, Touch::Drawer { .. }) && self.open != self.open_to {
            let d = self.open_to - self.open;
            self.open += if d.abs() <= 8 { d } else { d / 3 };
            self.place_drawer();
            moving = true;
        }
        moving || self.touch != Touch::None
    }

    fn event(&mut self, e: Event) {
        let (w, h) = self.size;
        match e {
            Event::Configure { window, w: cw, h: ch, .. } if window == self.wall.0 => {
                if (cw as i32, ch as i32) != self.size && cw > 0 {
                    self.size = (cw as i32, ch as i32);
                    self.layout();
                }
            }
            Event::Pointer { window, phase, x, y, .. } if self.pages.iter().any(|p| p.0 == window) || self.cards.iter().any(|c| c.1 .0 == window) => {
                // (the finger's place on the screen: a page's coordinates are where the page is, a card's start at its home place)
                let mut y = y;
                let (p, sx, sy, on_card) = match self.pages.iter().position(|q| q.0 == window) {
                    Some(p) => {
                        // (a page's window is a strip at its home place, the screen's left edge: its coordinates are put back to the page area's)
                        y += page_band(p, w, h, self.bar_h).0;
                        (p, x, y + self.bar_h, false)
                    }
                    None => {
                        let c = self.cards.iter().find(|c| c.1 .0 == window).copied().unwrap_or((0, self.wall, Rect::default()));
                        (c.0, x + c.2.x, y + c.2.y, true)
                    }
                };
                match phase {
                    Phase::Down => {
                        self.scroll_to = self.scroll;
                        self.touch = Touch::Page { x0: sx, y0: sy, scroll0: self.scroll, sideways: None, p };
                        let g = page_geometry(p, w, h, self.bar_h);
                        self.pending = None;
                        if let (Some(gr), false) = (g.grid, on_card) {
                            let (cols, rows) = (4, 2);
                            if gr.contains(x, y) {
                                let (col, row) = (((x - gr.x) * cols / gr.w.max(1)).clamp(0, cols - 1), ((y - gr.y) * rows / gr.h.max(1)).clamp(0, rows - 1));
                                self.pending = Some((p, (row * cols + col) as usize, ticks()));
                            }
                        }
                    }
                    Phase::Move => {
                        if let Touch::Page { x0, y0, scroll0, sideways, p: tp } = self.touch {
                            let (dx, dy) = (sx - x0, sy - y0);
                            let mut side = sideways;
                            if side.is_none() && dx.abs() > 14 && dx.abs() > dy.abs() {
                                side = Some(true);
                                self.pending = None;
                                if let Some((pp, _)) = self.pressed.take() {
                                    self.draw_page(pp);
                                }
                            } else if side.is_none() && dy.abs() > 24 {
                                side = Some(false);
                                self.pending = None;
                            }
                            self.touch = Touch::Page { x0, y0, scroll0, sideways: side, p: tp };
                            if side == Some(true) {
                                self.scroll = (scroll0 - dx).clamp(0, (PAGES as i32 - 1) * w);
                                self.place_pages();
                            }
                        }
                    }
                    Phase::Up | Phase::Cancel => {
                        if let Touch::Page { x0, scroll0, sideways, .. } = self.touch {
                            if sideways == Some(true) {
                                // it settles on the page the finger was taking it to: a fifth of the width is enough
                                let dx = sx - x0;
                                let base = (scroll0 + w / 2) / w;
                                let idx = if dx < -w / 5 { base + 1 } else if dx > w / 5 { base - 1 } else { base };
                                self.scroll_to = idx.clamp(0, PAGES as i32 - 1) * w;
                            } else {
                                // (a touch that came while the pages were still settling and lifted without a swipe: the pages go on to the nearest page, not stay where they were caught)
                                self.scroll_to = ((self.scroll + w / 2) / w).clamp(0, PAGES as i32 - 1) * w;
                            }
                        }
                        self.touch = Touch::None;
                        self.pending = None;
                        if let Some((pp, _)) = self.pressed.take() {
                            self.draw_page(pp);
                        }
                    }
                    Phase::Hover => {}
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.dock.0 => {
                let d = self.dock_rect();
                match phase {
                    Phase::Down => {
                        self.touch = Touch::Drawer { y0: y, open0: self.open, moved: false };
                        self.open_to = self.open;
                        let slot = ((x * 4) / d.2.max(1)).clamp(0, 3) as usize;
                        self.dock_pressed = Some(slot);
                        self.draw_dock();
                    }
                    Phase::Move => {
                        if let Touch::Drawer { y0, open0, moved } = self.touch {
                            let dy = y0 - y;
                            let moved = moved || dy.abs() > 12;
                            if moved {
                                if self.dock_pressed.take().is_some() {
                                    self.draw_dock();
                                }
                                self.open = (open0 + dy).clamp(0, h);
                                self.place_drawer();
                            }
                            self.touch = Touch::Drawer { y0, open0, moved };
                        }
                    }
                    Phase::Up | Phase::Cancel => {
                        self.settle_drawer();
                        if self.dock_pressed.take().is_some() {
                            self.draw_dock();
                        }
                    }
                    Phase::Hover => {}
                }
            }
            Event::Pointer { window, phase, y, .. } if window == self.drawer.0 => match phase {
                Phase::Down => {
                    self.touch = Touch::Drawer { y0: y + 0, open0: self.open, moved: false };
                    self.open_to = self.open;
                }
                Phase::Move => {
                    // (the drawer's own coordinates are the screen's, and it moves: the finger's place on the screen is what counts)
                    if let Touch::Drawer { y0, open0, .. } = self.touch {
                        let dy = y0 - y;
                        self.open = (open0 + dy).clamp(0, h);
                        self.place_drawer();
                        self.touch = Touch::Drawer { y0, open0, moved: true };
                    }
                }
                Phase::Up | Phase::Cancel => self.settle_drawer(),
                Phase::Hover => {}
            },
            _ => {}
        }
        let _ = w;
    }

    /// The finger lifted: the drawer goes on the way it was being taken (up opens it, down closes it); a touch that did not move leaves it as it was.
    fn settle_drawer(&mut self) {
        if let Touch::Drawer { open0, moved, .. } = self.touch {
            let h = self.size.1;
            self.open_to = if !moved { open0 } else if self.open > open0 { h } else if self.open < open0 { 0 } else { open0 };
        }
        self.touch = Touch::None;
    }
}

/// Connect and make the windows; `None` while the window service is not up yet or has not made this program the launcher (the manager says so a moment after the session starts).
fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let wall = win.create(Kind::Wallpaper, (0, 0), None).ok()?;
    let mut made: Vec<Window> = Vec::new();
    let mut ok = true;
    let ncards: usize = (0..PAGES).filter(|&p| card_group(p, sw as i32, sh as i32, 40).is_some()).count();
    for _ in 0..PAGES + 1 + ncards {
        match win.create(Kind::Home, (sw / 2, sh / 3), None) {
            Ok(w) => made.push(w),
            Err(_) => ok = false,
        }
    }
    let drawer = win.create(Kind::Overlay, (0, 0), None);
    if !ok || drawer.is_err() {
        for w in core::iter::once(wall).chain(made.iter().copied()).chain(drawer.ok()) {
            win.destroy(w);
        }
        return None;
    }
    let drawer = drawer.ok()?;
    // (nothing of the drawer shows until it is pulled)
    let _ = win.set_rect(drawer, 0, 0, 0, 0);
    let _ = win.set_title(wall, "Wallpaper");
    let _ = win.set_title(drawer, "App drawer");
    let pages = [made[0], made[1], made[2]];
    let mut cards = Vec::new();
    for p in 0..PAGES {
        if card_group(p, sw as i32, sh as i32, 40).is_some() {
            let win = made[PAGES + 1 + cards.len()];
            cards.push((p, win, Rect::default()));
        }
    }
    let mut ui = Ui {
        win,
        wall,
        pages,
        cards,
        dock: made[3],
        drawer,
        size: (sw as i32, sh as i32),
        bar_h: 40,
        scroll: 0,
        scroll_to: 0,
        open: 0,
        open_to: 0,
        sent_open: -1,
        slides: Vec::new(),
        sent_cx: Vec::new(),
        slid: false,
        placed: false,
        pending: None,
        touch: Touch::None,
        pressed: None,
        dock_pressed: None,
        shown_page: 0,
        minute: -1,
    };
    ui.layout();
    Some((win, ui))
}

impl UIAbility for Home {
    fn on_create(&mut self, ctx: &AppContext) {
        ctx.spawn(async move {
            let (win, mut ui) = loop {
                match setup() {
                    Some(x) => break x,
                    None => async_rt::sleep(30).await,
                }
            };
            let t0 = ticks();
            match photo_pixels() {
                Some(px) => match win.upload_image(ui.wall, PHOTO_ID, PHOTO_W, PHOTO_H, &px) {
                    Ok(()) => println!("[home] wallpaper uploaded in {} ticks", ticks() - t0),
                    Err(e) => println!("[home] wallpaper not uploaded: {e:?}"),
                },
                None => println!("[home] no wallpaper file"),
            }
            ui.draw_all();
            println!("[home] up on the window service");
            loop {
                let busy = ui.touch != Touch::None || ui.scroll != ui.scroll_to || ui.open != ui.open_to;
                if let Ok(e) = timeout(if busy { 2 } else { 10 }, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.step();
                // (the clock on the first page: drawn again when the minute changes, and not while something is moving or the drawer is up: the drawer's picture is kept)
                let (_, mm) = clock();
                if mm != ui.minute && ui.open == 0 && !busy {
                    ui.minute = mm;
                    ui.draw_card(0);
                }
            }
        });
    }
}

metallium_app!(Home);
