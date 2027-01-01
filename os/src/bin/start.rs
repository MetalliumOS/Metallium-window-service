//! start: the start screen (the launcher, `role = launcher`) on the window service, in the manner of Windows Phone 8.1's: the pinned apps as tiles that are windows onto the
//! wallpaper (it stays still while they scroll over it), on a dark page; a swipe to the left shows every app in order of name.
//! - Start: tiles small, medium or wide in a grid that scrolls up and down. A tap starts the app; a long press offers to unpin it, uninstall it, or edit home: the
//!   tile is in hand, it is dragged to move it, and a card at the top, as the system's other cards, has Unpin, Resize and Done.
//! - Apps: the installed apps under letter squares. A tap starts one; a long press offers the same (with pin to start where it is not pinned); a tap on a letter shows all letters.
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
use metallium_programs::apps::WidgetSize;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::sync::Mutex;
use metallium_programs::*;
use metallium_programs::tile;
use metallium_window::appicon::AppIcon;
use metallium_window::os::Windows;
use metallium_window::proto::{Event, Kind, Phase};
use metallium_window::scroll::Scroll;
use metallium_window::ui::{self, Theme};
use metallium_window::Window;

#[derive(Default)]
struct Start;

#[path = "../wallpaper.rs"]
mod wallpaper;
#[path = "../clock.rs"]
mod clock;

/// The system's own widget: a tile with the time and the date. It is no program: it is listed with the apps so that it can be pinned, sized and unpinned as they
/// are, and a tap on it opens Settings.
const CLOCK_ID: &str = "clock";
use wallpaper::{blurred, PHOTO_H, PHOTO_ID, PHOTO_W};

/// The page's colour (8.1's dark theme), and the text on it.
const BG: u32 = 0x000000;
const INK: u32 = 0xFFFFFF;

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

/// Where the pinned tiles are kept: `v 2`, then a line `t ID SIZE` a tile, in their order (SIZE `s`, `m` or `w`).
const LAYOUT_PATH: &str = "/data/start-layout";

/// The installed apps as start knows them, for the whole session: an app's number is its place here, which never changes (an uninstalled app stays, not `present`).
struct AppInfo {
    id: &'static str,
    name: &'static str,
    present: bool,
    /// Its own icon (`res/icon` in its package): shown in place of the name's first letter.
    icon: Option<&'static AppIcon>,
    /// The icon and the fixed size have been asked for (once a start of this program, and again when the app's name changes).
    asked: bool,
    /// The size the app holds its tile to (`res/widget`, `apps::widget_size`): the user cannot resize it.
    fixed: Option<Size>,
    /// The app's own tile colour (`res/widget`).
    tint: Option<u32>,
}

static APPS: Mutex<Vec<AppInfo>> = Mutex::new(Vec::new());
static THEME: Mutex<Option<Theme>> = Mutex::new(None);

fn th() -> Theme {
    THEME.lock().unwrap_or_default().shown()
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
    apps.push(AppInfo { id, name: id, present: false, icon: None, asked: false, fixed: None, tint: None });
    Some(apps.len() as u8 - 1)
}

fn app_name(a: u8) -> &'static str {
    APPS.lock().get(a as usize).map_or("?", |a| a.name)
}

fn app_id(a: u8) -> &'static str {
    APPS.lock().get(a as usize).map_or("", |a| a.id)
}

fn app_icon(a: u8) -> Option<&'static AppIcon> {
    APPS.lock().get(a as usize).and_then(|a| a.icon)
}

fn app_present(a: u8) -> bool {
    APPS.lock().get(a as usize).is_some_and(|a| a.present)
}

fn present_apps() -> Vec<u8> {
    APPS.lock().iter().enumerate().filter(|(_, a)| a.present).map(|(i, _)| i as u8).collect()
}

/// Ask the program manager which apps are installed. True when that changed; `None` when it did not answer.
fn app_fixed(a: u8) -> Option<Size> {
    APPS.lock().get(a as usize).and_then(|a| a.fixed)
}

/// The colour of `a`'s tile: the app's own, unless it has none or Look & feel has them off.
fn tile_tint(a: u8) -> u32 {
    let t = th();
    t.tile_tints().then(|| APPS.lock().get(a as usize).and_then(|a| a.tint)).flatten().unwrap_or(t.accent)
}

fn refresh_apps() -> Option<bool> {
    let list = metallium_programs::apps::list().ok()?;
    let mut changed = false;
    let mut seen: Vec<u8> = Vec::new();
    for e in &list {
        let Some(i) = intern(&e.id) else { continue };
        seen.push(i);
        // (asked for before the list is locked: the manager is called)
        let ask = APPS.lock().get(i as usize).is_some_and(|a| !a.asked || !a.present || a.name != e.name);
        let icon = ask.then(|| metallium_programs::apps::icon(&e.id).and_then(|t| AppIcon::parse(&t)));
        let widget = ask.then(|| metallium_programs::apps::widget(&e.id));
        let mut apps = APPS.lock();
        let a = &mut apps[i as usize];
        if let Some(w) = widget {
            let fixed = w.size.map(|s| match s {
                WidgetSize::Small => Size::Small,
                WidgetSize::Medium => Size::Medium,
                WidgetSize::Wide => Size::Wide,
            });
            changed |= a.fixed != fixed || a.tint != w.tint;
            (a.fixed, a.tint) = (fixed, w.tint);
        }
        if let Some(icon) = icon {
            a.asked = true;
            if a.icon != icon.as_ref() {
                changed = true;
                // (kept for as long as the program runs, as the names are)
                a.icon = icon.map(|i| &*alloc::boxed::Box::leak(alloc::boxed::Box::new(i)));
            }
        }
        if !a.present || a.name != e.name {
            changed = true;
            a.present = true;
            if a.name != e.name {
                a.name = leak(&e.name);
            }
        }
    }
    // (the clock is always there)
    if let Some(i) = intern(CLOCK_ID) {
        seen.push(i);
        let mut apps = APPS.lock();
        let a = &mut apps[i as usize];
        if !a.present {
            (a.present, a.asked, a.name, a.fixed) = (true, true, "Clock", Some(Size::Wide));
            changed = true;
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

/// How long an app closed to be uninstalled has to end (ticks of 10 ms).
const REMOVE_WAIT: u64 = 500;

/// The editor's card: how long it takes to come or go (ticks of 10 ms) and how far above its place it begins (percent of its height), as the system's other cards.
const CARD_TICKS: u64 = 20;
const CARD_RISE_PCT: i32 = 33;

/// The editor's card, a window of its own over the status bar.
#[derive(Clone, Copy)]
struct Card {
    win: Window,
    /// Its height, the status bar's part of it included.
    h: i32,
    /// It is going, not coming.
    going: bool,
    /// When it began to move, set once what changed with it is on the screen: drawing the page again takes about as long as the move itself.
    t0: Option<u64>,
    /// When that was asked to be said.
    asked: Option<u64>,
    /// It is where it stays.
    settled: bool,
    /// How far down on the screen the page went as this card began to move (less than zero: up): the page moves that far with it.
    shift: i32,
    /// It has the photo, for a pressed button's Magic.
    photo: bool,
}

/// Start's grid: cells across (small tiles), a medium tile two of them and a wide one four.
const COLUMNS: i32 = 6;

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
    fn name(self) -> &'static str {
        match self {
            Size::Small => "Small",
            Size::Medium => "Medium",
            Size::Wide => "Wide",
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

/// How long the tiles take to leave (ticks of 10 ms): the window service's latest delay and the time one takes.
const WAVE_TICKS: u64 = 50;

/// How long a tile takes to come onto start (pinned), and to go (unpinned: the same, backwards) (ticks), and the size it comes from (of 1000).
const POP_TICKS: u64 = 22;
const POP_FROM: i64 = 600;
/// How long the clock waits after the page is drawn again around it (ticks): that drawing takes several frames' time, which the movement would otherwise lose.
const POP_SETTLE: u64 = 8;

/// A tile coming onto start or going from it (or, `row`, an uninstalled app's line going from the list of apps): whose, since when (`None`: not yet, the page is
/// still on its way there) and which way.
#[derive(Clone, Copy)]
struct Pop {
    app: u8,
    t0: Option<u64>,
    out: bool,
    /// Its app is uninstalled: the list of apps is read again once the tile has gone.
    removed: bool,
    row: bool,
}

impl Pop {
    /// How much of the tile is there (of 1000): quick at first and gentle as it arrives, and going the mirror of that.
    fn shown(&self, now: u64) -> i64 {
        let t = (self.t0.map_or(0, |t0| now.saturating_sub(t0)).min(POP_TICKS) * 1000 / POP_TICKS) as i64;
        let t = if self.out { 1000 - t } else { t };
        let left = 1000 - t;
        1000 - left * left / 1000 * left / 1000
    }

    fn done(&self, now: u64) -> bool {
        self.t0.is_some_and(|t0| now >= t0 + POP_TICKS)
    }
}

/// How long a live tile shows a face, and how long it takes to turn to the other (ticks).
const FACE_TICKS: u64 = 600;
const TURN_TICKS: u64 = 30;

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

#[path = "../clockfont.rs"]
mod clockfont;

/// `time` (digits and a colon) in the middle of `r` in Creato Display, its figures `h` high, or less where they would not fit across. Larger than the largest
/// text face, so drawn from the font's outlines.
fn big_time(l: &mut CommandList, r: Rect, time: &str, h: i32) {
    let glyph = |c: char| &clockfont::GLYPHS[c.to_digit(10).map_or(10, |d| d as usize)];
    let units: i32 = time.chars().map(|c| glyph(c).0).sum();
    let cap = clockfont::CAP;
    let h = h.min(r.w * 92 / 100 * cap / units.max(1)).max(8);
    // (in 16ths of a pixel)
    let at = |u: i32| (u as i64 * h as i64 * 16 / cap as i64) as i32;
    let mut x = r.x * 16 + (r.w * 16 - at(units)) / 2;
    let base = r.y * 16 + (r.h + h) * 8;
    let mut pts = Vec::new();
    for c in time.chars() {
        let (advance, outline) = glyph(c);
        pts.clear();
        pts.extend(outline.iter().map(|&(gx, gy)| (x + at(gx as i32), base - at(gy as i32))));
        let _ = l.poly(&pts, INK, 255);
        x += at(*advance);
    }
}

fn stroke(l: &mut CommandList, x0: i32, y0: i32, x1: i32, y1: i32, w: i32, color: u32) {
    let _ = l.line((x0 * 16, y0 * 16), (x1 * 16, y1 * 16), w * 16, color, 255);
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

/// The editor's buttons, left to right.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Edit {
    Unpin,
    Resize,
    Done,
}

/// What a long press on a tile or in the app list offers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Pin,
    Unpin,
    Uninstall,
    /// The tile's next size (medium, small, wide).
    Resize,
    /// The app's page in Settings (its permissions).
    Permissions,
    EditHome,
}

impl Item {
    /// What the menu says (`armed`: Uninstall was tapped once).
    fn label(self, armed: bool) -> &'static str {
        match self {
            Item::Pin => "pin to start",
            Item::Unpin => "unpin from start",
            Item::Uninstall if armed => "tap again to uninstall",
            Item::Uninstall => "uninstall",
            Item::Resize => "resize",
            Item::Permissions => "permissions",
            Item::EditHome => "edit home",
        }
    }
}

/// The menu of a long press: the app, the tile or row pressed (view coordinates), what it offers, and whether Uninstall was tapped once.
struct Menu {
    app: u8,
    at: Rect,
    items: Vec<Item>,
    armed: bool,
}

struct Ui {
    win: Windows,
    wall: Window,
    /// The photo as read, and the blur it was last uploaded with (none: not yet).
    photo: Option<Vec<u8>>,
    photo_blur: Option<(u8, u8, u8, u32, u8)>,
    /// Which wallpaper `photo` is.
    photo_of: u8,
    /// The photo blurred as `photo_base_blur` says, before the vibrancy: kept so that the vibrancy slider does not blur it again.
    photo_base: Vec<u32>,
    photo_base_blur: Option<u8>,
    /// Over the strips, drawn empty: every touch on the pages comes to it, in coordinates that stay put (a strip's start at its layer's corner, which moves with
    /// every step of a scroll, and a strip is used again for another part of the page: a touch given in a strip's could be read a whole strip away).
    touch: Window,
    pieces: Vec<Piece>,
    /// The tile picked up, and the letters' grid or the menu: windows over the strips.
    held: Window,
    over: Window,
    /// The tile being pinned or unpinned: drawn once, then only scaled and faded by the window service, which is what keeps it smooth.
    ghost: Window,
    held_layer: Option<(i32, i32, u32, u32)>,
    /// Where the window over everything is now (none: it has no size).
    over_at: Option<(i32, i32, i32, i32)>,
    /// The editor's button under a finger.
    bar_down: Option<Edit>,
    /// The editor's card, while home is edited and as it goes.
    card: Option<Card>,
    /// How much of the top of start the card takes (0 while not edited), and how far the last packing moved what is on the screen.
    under: i32,
    shift: i32,
    /// The blurred photo is in the window over everything too (for the editor's Done button, which shows it).
    over_photo: bool,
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
    /// What apps put on their tiles (`metallium_programs::tile`), and the manager's number of that state.
    live: Vec<(u8, tile::Content)>,
    live_seq: Option<u64>,
    /// Per tile, the face it was last drawn with ([`Ui::face_now`]).
    faces: Vec<u32>,
    /// An app is over the home screen: nothing on it turns.
    covered: bool,
    /// The minute the clock tile was last drawn for.
    minute: i64,
    /// An app tapped, started once the tiles are gone (at this tick).
    starting: Option<(u8, u64)>,
    edit: Option<usize>,
    /// While a tile picked up is moved: its top left (view coordinates).
    held_at: Option<(i32, i32)>,
    /// Where on the tile the finger holds it (from its top left), and where (view x, content y) the last swap happened.
    grab: (i32, i32),
    swap_at: Option<(i32, i32)>,
    menu: Option<Menu>,
    /// A tile being pinned or unpinned.
    pop: Option<Pop>,
    /// An app being removed that had to be closed first: it, and the tick to give up at.
    removing: Option<(u8, u64)>,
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
        grid(self.size.0, COLUMNS)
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
        // (an app's fixed size holds whatever the layout says, or a gesture asked)
        for t in &mut self.tiles {
            if let Some(s) = app_fixed(t.app) {
                t.size = s;
            }
        }
        let gr = self.grid();
        let (rects, end) = pack(&self.tiles, &gr);
        self.rects = rects;
        // (while home is edited the page begins under the card)
        let was = self.under - self.start_scroll.offset();
        let under = if self.edit.is_some() { self.card_h() - self.top() } else { 0 };
        for r in &mut self.rects {
            r.y += under;
        }
        self.content_h = end + under + gr.g + self.size.0 / 6;
        let vh = self.view().1;
        let (sh, ah) = (self.page_h(Page::Start), self.page_h(Page::Apps));
        self.start_scroll.set_bounds(vh, sh);
        self.apps_scroll.set_bounds(vh, ah);
        self.under = under;
        self.shift = under - self.start_scroll.offset() - was;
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
            // (while the page moves with the card, what is seen now and what will be)
            let lift = self.lift(p);
            let margin = if moving || p != front { 0 } else { 1 };
            let last = (self.page_h(p).max(vh) - 1) / PIECE + 1;
            let first = (off.min(off - lift).div_euclid(PIECE) - margin).max(-1);
            let end = ((off.max(off - lift) + vh - 1).div_euclid(PIECE) + margin).min(last);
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
            let layer = (self.page_x(a.0), top + a.1 * PIECE - self.scroll(a.0).offset() + self.lift(a.0), w as u32, PIECE as u32);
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
        // (every tile's place is open to the wallpaper, the one in hand's too: at rest that tile, drawn in its own window, looks as any other; while it is moved its
        // place shows where it will land)
        // (a tile on its way in or out is not drawn here: its place is empty, and the tile is a window of its own, `ghost`)
        let gone = self.pop.and_then(|p| self.tiles.iter().position(|t| t.app == p.app));
        let holes: Vec<Rect> = self.rects.iter().enumerate().filter(|(i, _)| Some(*i) != gone).map(|(_, r)| local(*r)).collect();
        fill_except(&mut l, local(band), &holes, BG);
        for (i, r) in self.rects.iter().enumerate() {
            if r.bottom() <= y0 || r.y >= y0 + PIECE {
                continue;
            }
            if Some(i) == gone {
                continue;
            }
            let r = local(*r);
            if Some(i) == self.edit {
                if self.held_at.is_some() {
                    let _ = l.fill_round(r, 0, tile_tint(self.tiles[i].app), t.tile_alpha as u32);
                }
                continue;
            }
            let _ = l.fill_round(r, 0, tile_tint(self.tiles[i].app), t.tile_alpha as u32);
            self.live_face(&mut l, r, i);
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
        if app_id(tile.app) == CLOCK_ID {
            return self.clock_face(l, r, tile.size);
        }
        let name = app_name(tile.app);
        let first: String = name.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
        let face = if tile.size == Size::Small { FaceId::Large } else { FaceId::Display };
        match app_icon(tile.app) {
            // (its own icon: in the middle, over the name)
            Some(icon) => {
                let s = r.h * if tile.size == Size::Small { 56 } else { 44 } / 100;
                let cy = r.y + r.h * if tile.size == Size::Small { 50 } else { 45 } / 100;
                icon.draw(l, Rect::new(r.x + (r.w - s) / 2, cy - s / 2, s, s), INK);
            }
            None => centred(l, Rect::new(r.x, r.y, r.w, r.h * 9 / 10), face, INK, 255, &first),
        }
        if tile.size != Size::Small {
            let b = ui::bounds(FaceId::Caption, name);
            let pad = (r.w / 24).max(10);
            text(l, r.x + pad, r.y + r.h - b.h - pad, FaceId::Caption, INK, 255, name);
        }
    }

    /// The clock's tile: the time in figures as large as the tile takes, and under it, where there is room, the date.
    fn clock_face(&self, l: &mut CommandList, r: Rect, size: Size) {
        let ((hh, mm), date) = clock::now();
        let time = format!("{hh:02}:{mm:02}");
        if size == Size::Small {
            return big_time(l, r, &time, r.h * 34 / 100);
        }
        let Some(d) = date else { return big_time(l, r, &time, r.h / 2) };
        big_time(l, Rect::new(r.x, r.y, r.w, r.h * 70 / 100), &time, r.h * 46 / 100);
        // (the weekday over the day and month where the tile is too narrow for both on a line)
        let text = clock::date_text(d);
        let (day, rest) = text.split_once(", ").unwrap_or((&text, ""));
        if ui::bounds(FaceId::Title, &text).w <= r.w * 9 / 10 {
            centred(l, Rect::new(r.x, r.y + r.h * 68 / 100, r.w, r.h * 22 / 100), FaceId::Title, INK, 255, &text);
        } else {
            centred(l, Rect::new(r.x, r.y + r.h * 64 / 100, r.w, r.h * 16 / 100), FaceId::Body, INK, 255, day);
            centred(l, Rect::new(r.x, r.y + r.h * 80 / 100, r.w, r.h * 16 / 100), FaceId::Body, INK, 255, rest);
        }
    }

    /// What tile `i`'s app has put on it.
    fn content(&self, i: usize) -> Option<&tile::Content> {
        let a = self.tiles.get(i)?.app;
        self.live.iter().find(|c| c.0 == a).map(|c| &c.1)
    }

    /// The face tile `i` has now: a thousand when it shows its app's lines rather than the icon, plus how far it has turned to it, out of [`TURN_TICKS`]. Each
    /// tile keeps its own time, so that they do not all turn at once.
    fn face_now(&self, i: usize) -> u32 {
        if self.tiles[i].size == Size::Small || self.content(i).is_none_or(|c| c.lines.is_empty()) {
            return TURN_TICKS as u32;
        }
        let at = ticks() + self.tiles[i].app as u64 * 173;
        let lines = at / FACE_TICKS % 2 == 1;
        lines as u32 * 1000 + (at % FACE_TICKS).min(TURN_TICKS) as u32
    }

    fn turning(&self) -> bool {
        self.faces.iter().any(|f| f % 1000 < TURN_TICKS as u32)
    }

    /// Turn the live tiles that are due, while the home screen is in sight and at rest.
    fn turn_tiles(&mut self) {
        if self.covered || self.edit.is_some() || self.card.is_some() || self.finger.is_some() || self.letters || self.menu.is_some() || self.starting.is_some() {
            return;
        }
        let mut changed = false;
        let ((hh, mm), _) = clock::now();
        if hh * 60 + mm != self.minute {
            self.minute = hh * 60 + mm;
            for i in 0..self.tiles.len().min(self.rects.len()) {
                if app_id(self.tiles[i].app) == CLOCK_ID {
                    self.stale_rect(self.rects[i]);
                    changed = true;
                }
            }
        }
        self.faces.resize(self.tiles.len(), TURN_TICKS as u32);
        for i in 0..self.tiles.len().min(self.rects.len()) {
            let face = self.face_now(i);
            if self.faces[i] != face {
                self.faces[i] = face;
                self.stale_rect(self.rects[i]);
                changed = true;
            }
        }
        if changed {
            self.sync();
        }
    }

    /// Read what the apps have on their tiles, if any of it changed.
    fn load_live(&mut self) {
        let seq = tile::sequence();
        if seq == self.live_seq {
            return;
        }
        self.live_seq = seq;
        self.live = present_apps().into_iter().filter_map(|a| tile::get(app_id(a)).map(|c| (a, c))).collect();
        self.faces.clear();
        self.stale(Some(Page::Start));
        self.sync();
    }

    /// Tile `i` at `r`: the icon and name, and what its app put there: a count in the corner, and lines of text the tile turns to and back from, sliding up.
    fn live_face(&self, l: &mut CommandList, r: Rect, i: usize) {
        let tile = self.tiles[i];
        let Some(c) = self.content(i) else { return self.tile_face(l, r, tile) };
        let face = self.faces.get(i).copied().unwrap_or(TURN_TICKS as u32);
        let (lines, turned) = (face >= 1000, (face % 1000) as i32);
        let draw = |l: &mut CommandList, r: Rect, lines: bool| if lines { self.lines_face(l, r, tile, c) } else { self.tile_face(l, r, tile) };
        if tile.size == Size::Small || c.lines.is_empty() {
            self.tile_face(l, r, tile);
        } else if turned >= TURN_TICKS as i32 {
            draw(l, r, lines);
        } else {
            let up = r.h * turned / TURN_TICKS as i32;
            let _ = l.push_clip(r);
            draw(l, Rect::new(r.x, r.y - up, r.w, r.h), !lines);
            draw(l, Rect::new(r.x, r.y + r.h - up, r.w, r.h), lines);
            let _ = l.pop_clip();
        }
        if c.count > 0 {
            let n = format!("{}", c.count.min(999));
            let face = if tile.size == Size::Small { FaceId::Body } else { FaceId::Title };
            let b = ui::bounds(face, &n);
            let pad = (r.w / 24).max(10);
            text(l, r.x + r.w - b.w - pad, r.y + pad, face, INK, 255, &n);
        }
    }

    /// The face with the app's lines: them from the top, the app's name at the bottom as on the icon's face.
    fn lines_face(&self, l: &mut CommandList, r: Rect, tile: Tile, c: &tile::Content) {
        let pad = (r.w / 24).max(10);
        let lh = ui::bounds(FaceId::Body, "Ag").h * 5 / 4;
        let name = app_name(tile.app);
        let b = ui::bounds(FaceId::Caption, name);
        let _ = l.push_clip(Rect::new(r.x + pad, r.y + pad, r.w - 2 * pad, (r.h - b.h - 3 * pad).max(0)));
        for (k, line) in c.lines.iter().enumerate() {
            // (clear of the count in the corner)
            text(l, r.x + pad, r.y + pad + k as i32 * lh + if c.count > 0 { lh } else { 0 }, FaceId::Body, INK, 255, line);
        }
        let _ = l.pop_clip();
        text(l, r.x + pad, r.y + r.h - b.h - pad, FaceId::Caption, INK, 255, name);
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
        let gone = self.pop.filter(|p| p.row).map(|p| Row::App(p.app));
        for (i, row) in self.rows.iter().enumerate() {
            let y = self.rows_top() + i as i32 * rh - y0;
            if y + rh <= 0 || y >= PIECE {
                continue;
            }
            match row {
                Row::Letter(_) => holes.extend(ring(square(y))),
                Row::App(_) if Some(*row) == gone => {}
                Row::App(_) => holes.push(square(y)),
            }
        }
        fill_except(&mut l, Rect::new(0, 0, w, PIECE), &holes, BG);
        for (i, row) in self.rows.iter().enumerate() {
            let y = self.rows_top() + i as i32 * rh - y0;
            if y + rh <= 0 || y >= PIECE || Some(*row) == gone {
                continue;
            }
            let sq = square(y);
            let lit = self.lit == Some(Lit::Row(i));
            let alpha = if lit { 150 } else { 255 };
            match *row {
                Row::Letter(c) => {
                    let mut b = [0u8; 4];
                    // (the outline shows the blurred wallpaper under a tile's tint)
                    for bar in ring(sq) {
                        let _ = l.fill_round(bar, 0, t.accent, t.tile_alpha as u32);
                    }
                    let s = c.to_ascii_uppercase().encode_utf8(&mut b);
                    let bb = ui::bounds(FaceId::Title, "A");
                    text(&mut l, sq.x + side / 8, sq.y + side - bb.h - side / 8, FaceId::Title, INK, alpha, s);
                }
                Row::App(a) => self.app_line(&mut l, a, sq, y, alpha),
            }
            // (a pressed letter's outline dims; a pressed app's square stays as it is)
            if lit && matches!(row, Row::Letter(_)) {
                ring(sq).iter().for_each(|b| {
                    let _ = l.fill_blend(*b, BG, 140);
                });
            }
        }
        l
    }

    /// An app's line in the list, its top at `y`: its square `sq` (left open in the page) under its tint with its symbol, and its name.
    fn app_line(&self, l: &mut CommandList, a: u8, sq: Rect, y: i32, alpha: u32) {
        let (m, rh, side) = (self.size.0 / 24, self.row_h(), sq.w);
        let _ = l.fill_round(sq, 0, tile_tint(a), th().tile_alpha as u32);
        let name = app_name(a);
        let first: String = name.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
        match app_icon(a) {
            Some(icon) => {
                let s = side * 64 / 100;
                icon.draw(l, Rect::new(sq.x + (side - s) / 2, sq.y + (side - s) / 2, s, s), INK);
            }
            None => centred(l, sq, FaceId::Title, INK, 255, &first),
        }
        let b = ui::bounds(FaceId::Title, name);
        text(l, m + side + m, y + (rh - b.h) / 2, FaceId::Title, INK, alpha, name);
    }

    /// The editor's card: its height (the status bar's, which it covers, included), its buttons' height, and its buttons.
    fn card_h(&self) -> i32 {
        let (w, _) = self.size;
        let m = w / 20;
        self.top() + m + ui::bounds(FaceId::Large, "Ag").h + m + self.card_button_h() + m
    }
    fn card_button_h(&self) -> i32 {
        ((self.size.1 / 6).max(360) / 4).max(110)
    }
    fn card_buttons(&self) -> Vec<(Rect, Edit)> {
        let w = self.size.0;
        let m = w / 20;
        let bh = self.card_button_h();
        // (a widget with one size has no Resize: the other two share the row)
        let one_size = self.edit.and_then(|e| self.tiles.get(e)).is_some_and(|t| app_fixed(t.app).is_some());
        let all: &[Edit] = if one_size { &[Edit::Unpin, Edit::Done] } else { &[Edit::Unpin, Edit::Resize, Edit::Done] };
        let n = all.len() as i32;
        let bw = (w - (n + 1) * m) / n;
        all.iter().enumerate().map(|(i, &e)| (Rect::new(m + i as i32 * (bw + m), self.card_h() - bh - m, bw, bh), e)).collect()
    }

    /// The card follows the editor: it comes when a tile is taken in hand, shows that tile's name and size, and goes when editing ends.
    fn sync_card(&mut self) {
        if self.edit.is_none() {
            if let Some(c) = self.card.as_mut().filter(|c| !c.going) {
                (c.going, c.t0, c.asked, c.settled, c.shift) = (true, None, None, false, self.shift);
            }
            return;
        }
        // (one that was going is made anew: it lies over whatever came since)
        if let Some(c) = self.card.filter(|c| c.going) {
            self.win.destroy(c.win);
            self.card = None;
        }
        if self.card.is_none() {
            let (w, h) = (self.size.0, self.card_h());
            let Ok(win) = self.win.create(Kind::Overlay, (w as u32, h as u32), None) else { return };
            let _ = self.win.set_title(win, "Edit home");
            let _ = self.win.set_rect(win, 0, -(h * CARD_RISE_PCT / 100), w as u32, h as u32);
            let _ = self.win.set_fade(win, 255);
            self.card = Some(Card { win, h, going: false, t0: None, asked: None, settled: false, shift: self.shift, photo: false });
        }
        self.draw_card();
    }

    fn draw_card(&mut self) {
        let Some(c) = self.card.filter(|c| !c.going) else { return };
        let Some(t) = self.edit.and_then(|e| self.tiles.get(e)).copied() else { return };
        let (w, top) = (self.size.0, self.top());
        let m = w / 20;
        let mut f = ui::Frame::new((w as u32, c.h as u32), (0, 0), th());
        f.card(Rect::new(0, 0, w, c.h));
        let (large, body) = (ui::bounds(FaceId::Large, "Ag").h, ui::bounds(FaceId::Body, "Ag").h);
        f.text(m, top + m, FaceId::Large, ui::Ink::Primary, app_name(t.app));
        f.text_right(w - m, top + m + (large - body) * 2 / 3, FaceId::Body, ui::Ink::Secondary, t.size.name());
        // (buttons as every card's: Magic while a finger is on one)
        for (r, e) in self.card_buttons() {
            let label = match e {
                Edit::Unpin => "Unpin",
                Edit::Resize => "Resize",
                Edit::Done => "Done",
            };
            let down = self.bar_down == Some(e);
            f.button(r, ui::Tone::Control, label, down);
            if down {
                let l = f.list();
                if c.photo {
                    self.magic(l, r, 0);
                } else {
                    let _ = l.fill(r, th().accent);
                }
                ui::label_centred(l, r, if r.h >= 120 { FaceId::Large } else { FaceId::Title }, INK, 255, label);
            }
        }
        let _ = self.win.draw(c.win, &f.into_list(), false);
    }

    /// What changed with the card is on the screen: it begins to move.
    fn card_start(&mut self) {
        if let Some(c) = self.card.as_mut().filter(|c| c.t0.is_none() && c.asked.is_some()) {
            c.t0 = Some(ticks());
        }
    }

    /// How far from its place a page is drawn while it moves with the card: the whole way before the card starts, none when it is there.
    fn lift(&self, p: Page) -> i32 {
        let Some(c) = self.card.filter(|c| !c.settled && p == Page::Start) else { return 0 };
        let k = c.t0.map_or(0, |t0| (ticks().saturating_sub(t0).min(CARD_TICKS) * 1000 / CARD_TICKS) as i32);
        -c.shift * (1000 - ui::ease_out(k)) / 1000
    }

    /// The card comes or goes: it slides and fades. Whether it moved (the page moves with it).
    fn step_card(&mut self) -> bool {
        let Some(mut c) = self.card.filter(|c| !c.settled) else { return false };
        // (first, once: to be told when the page as it now is has been shown, by an empty frame sent after it; the clock starts then, or after a second without word)
        let Some(t0) = c.t0 else {
            match c.asked {
                None => {
                    let _ = self.win.draw(self.touch, &CommandList::new(), true);
                    self.card = Some(Card { asked: Some(ticks()), ..c });
                }
                Some(a) if ticks().saturating_sub(a) >= 100 => self.card_start(),
                Some(_) => {}
            }
            return false;
        };
        let t = ticks().saturating_sub(t0);
        if t >= CARD_TICKS && c.going {
            self.win.destroy(c.win);
            self.card = None;
            return true;
        }
        let k = (t.min(CARD_TICKS) * 1000 / CARD_TICKS) as i32;
        let e = if c.going { 1000 - ui::ease_out(k) } else { ui::ease_out(k) };
        // (the fade: smooth at both ends)
        let a = e * e * (3000 - 2 * e) / 1_000_000;
        let _ = self.win.set_rect(c.win, 0, -(c.h * CARD_RISE_PCT / 100) * (1000 - e) / 1000, self.size.0 as u32, c.h as u32);
        let _ = self.win.set_fade(c.win, (255 - 255 * a / 1000) as u8);
        c.settled = t >= CARD_TICKS;
        self.card = Some(c);
        true
    }

    /// A finger on the card: the button it went down on is done if it lifts on it.
    fn card_pointer(&mut self, phase: Phase, x: i32, y: i32) {
        let Some(c) = self.card.filter(|c| !c.going) else { return };
        let on = self.card_buttons().into_iter().find(|b| b.0.contains(x, y)).map(|b| b.1);
        match phase {
            Phase::Down => {
                // (the photo, for the pressed button's Magic: sent at the first press, so that the card does not wait for it to come)
                if !c.photo && on.is_some() {
                    if let Some(b) = self.photo_blur {
                        let mut img = self.photo_base.clone();
                        wallpaper::vivid(&mut img, b.1);
                        wallpaper::styled(&mut img, b.2, b.3);
                        let photo = self.win.upload_image(c.win, PHOTO_ID, PHOTO_W, PHOTO_H, &img).is_ok();
                        self.card = Some(Card { photo, ..c });
                    }
                }
                self.bar_down = on;
                self.draw_card();
            }
            Phase::Move | Phase::Hover => {}
            Phase::Up | Phase::Cancel => {
                let was = self.bar_down.take();
                if phase == Phase::Up && was.is_some() && was == on {
                    if let Some(e) = on {
                        self.bar_tap(e);
                    }
                }
                self.draw_card();
                self.sync();
            }
        }
    }

    /// One of the editor's buttons, tapped.
    fn bar_tap(&mut self, e: Edit) {
        let Some(i) = self.edit.filter(|&i| i < self.tiles.len()) else { return };
        match e {
            Edit::Unpin => self.unpin(self.tiles[i].app),
            Edit::Resize => {
                self.tiles[i].size = self.tiles[i].size.next();
                self.repack();
                self.stale(Some(Page::Start));
                self.draw_held();
                self.draw_card();
                self.save();
            }
            Edit::Done => self.leave_edit(),
        }
    }

    /// Where the tile picked up shows (view coordinates): its place, or where the finger holds it.
    fn held_rect(&self) -> Option<Rect> {
        let e = self.edit?;
        let r = *self.rects.get(e)?;
        if self.pop.is_some_and(|p| self.tiles.get(e).is_some_and(|t| t.app == p.app)) {
            return None;
        }
        Some(match self.held_at {
            Some((x, y)) => Rect::new(x, y, r.w, r.h),
            None => Rect::new(r.x + self.page_x(Page::Start), r.y - self.start_scroll.offset() + self.lift(Page::Start), r.w, r.h),
        })
    }

    /// The tile picked up: a window of its own (drawn when it is picked up or changes size), its layer moved with the finger or the scroll.
    fn place_held(&mut self) {
        let top = self.top();
        let (w, vh) = self.view();
        match self.held_rect() {
            Some(r) => {
                let layer = (r.x, top + r.y, r.w as u32, r.h as u32);
                if self.held_layer != Some(layer) {
                    if self.held_layer.is_none_or(|l| (l.2, l.3) != (layer.2, layer.3)) {
                        let _ = self.win.set_rect(self.held, 0, top, w as u32, vh as u32);
                    }
                    let _ = self.win.set_layer_rect(self.held, layer);
                    self.held_layer = Some(layer);
                    // (while it is moved its Magic is of where it is: drawn again there)
                    if self.held_at.is_some() {
                        self.draw_held_at(layer.0, layer.1);
                    }
                }
            }
            None => {
                if self.held_layer.take().is_some() {
                    let _ = self.win.set_rect(self.held, 0, 0, 0, 0);
                }
            }
        }
    }

    /// The tile in hand's picture. At rest it is a tile as any other (its place in the strip is open to the wallpaper). While it is moved it passes over the page and
    /// the other tiles, and brings the wallpaper along: the blurred photo where it lies on the screen, under its tint, as a tile shows it (see `draw_held_at`).
    fn draw_held(&mut self) {
        if self.edit.is_none_or(|e| e >= self.tiles.len()) {
            return;
        }
        self.held_layer = None;
        self.place_held();
        if self.held_at.is_none() {
            self.draw_held_at(0, 0);
        }
    }

    /// The tile in hand's picture, its top left at (`x`, `y`) of the screen.
    fn draw_held_at(&self, x: i32, y: i32) {
        let Some(e) = self.edit.filter(|&e| e < self.tiles.len()) else { return };
        let t = th();
        let r0 = self.rects[e];
        let r = Rect::new(0, 0, r0.w, r0.h);
        let tint = tile_tint(self.tiles[e].app);
        let mut l = CommandList::new();
        let moved = self.held_at.is_some();
        if moved && self.over_photo {
            let (sw, sh) = self.size;
            let (iw, ih) = if sw * PHOTO_H >= sh * PHOTO_W { (sw, sw * PHOTO_H / PHOTO_W) } else { (sh * PHOTO_W / PHOTO_H, sh) };
            let _ = l.push_clip(r);
            let _ = l.blit_scaled(ImageId(PHOTO_ID), Rect::new((sw - iw) / 2 - x, (sh - ih) / 2 - y, iw, ih), 0, 255);
            let _ = l.pop_clip();
        }
        // (no photo: nearly solid, so that what it passes over does not show through)
        let _ = l.fill_round(r, 0, tint, if moved && !self.over_photo { 235 } else { t.tile_alpha as u32 });
        self.tile_face(&mut l, r, self.tiles[e]);
        let _ = self.win.draw(self.held, &l, false);
    }

    /// Magic over `r` of the window over everything, whose top is row `y0` of the screen: the blurred wallpaper where it lies on the screen, under the accent's
    /// tint, as a tile is. The photo is that window's own copy (a hole would show what is under the window).
    fn magic(&self, l: &mut CommandList, r: Rect, y0: i32) {
        let (sw, sh) = self.size;
        let (iw, ih) = if sw * PHOTO_H >= sh * PHOTO_W { (sw, sw * PHOTO_H / PHOTO_W) } else { (sh * PHOTO_W / PHOTO_H, sh) };
        let t = th();
        let _ = l.push_clip(r);
        let _ = l.blit_scaled(ImageId(PHOTO_ID), Rect::new((sw - iw) / 2, (sh - ih) / 2 - y0, iw, ih), 0, 255);
        let _ = l.pop_clip();
        let _ = l.fill_round(r, 0, t.accent, t.tile_alpha as u32);
    }

    /// The window over everything, for the letters' grid or the menu; neither: it goes. (The editor's card follows from here too.)
    fn draw_over(&mut self) {
        let (w, vh) = self.view();
        let top = self.top();
        self.sync_card();
        let want = (self.letters || self.menu.is_some()).then_some((0, top, w, vh));
        if want != self.over_at {
            let r = want.unwrap_or((0, 0, 0, 0));
            let _ = self.win.set_rect(self.over, r.0, r.1, r.2 as u32, r.3 as u32);
            self.over_at = want;
        }
        if want.is_none() {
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
                if on && self.over_photo {
                    self.magic(&mut l, r, top);
                } else if on {
                    let _ = l.fill_round(r, 0, t.accent, 255);
                } else {
                    let _ = l.fill_round(r, 0, 0x262626, 255);
                }
                let mut b = [0u8; 4];
                text(&mut l, r.x + g * 2, r.y + r.h - ui::bounds(FaceId::Large, "A").h - g * 2, FaceId::Large, INK, if on { 255 } else { 90 }, c.to_ascii_uppercase().encode_utf8(&mut b));
            }
        } else if let Some(menu) = self.menu.as_ref() {
            let r = self.menu_rect(menu);
            // (the system's menu: a grey square, no edge)
            let _ = l.fill_round(r, 0, ui::MENU, 255);
            let rh = self.row_h();
            for (k, item) in menu.items.iter().enumerate() {
                let s = item.label(menu.armed);
                let b = ui::bounds(FaceId::Title, s);
                text(&mut l, r.x + m, r.y + k as i32 * rh + (rh - b.h) / 2, FaceId::Title, INK, 255, s);
            }
        }
        let _ = self.win.draw(self.over, &l, false);
    }

    fn letter_cell(&self) -> (i32, i32) {
        let w = self.size.0;
        let m = w / 24;
        let g = (w / 90).max(6);
        ((w - 2 * m - 3 * g) / 4, g)
    }

    /// Under what was pressed, or over it where there is no room under.
    fn menu_rect(&self, menu: &Menu) -> Rect {
        let (w, vh) = self.view();
        let m = w / 24;
        let h = menu.items.len() as i32 * self.row_h();
        let mut y = menu.at.bottom();
        if y + h > vh {
            y = menu.at.y - h;
        }
        // (as wide as its longest item, either wording of Uninstall counted so that it does not change size; at the left edge of what was pressed, inside the screen)
        let widest = menu.items.iter().flat_map(|i| [i.label(false), i.label(true)]).map(|s| ui::bounds(FaceId::Title, s).w).max().unwrap_or(0);
        let mw = (widest + 2 * m).min(w - 2 * m);
        Rect::new(menu.at.x.clamp(m, w - m - mw), y.clamp(0, (vh - h).max(0)), mw, h)
    }

    /// The menu of a long press on app `a`, at `at`.
    fn open_menu(&mut self, a: u8, at: Rect, on_tile: bool) {
        let pinned = self.tiles.iter().any(|t| t.app == a);
        let mut items = alloc::vec![if pinned { Item::Unpin } else { Item::Pin }];
        // (on start only, and not a widget that has one size)
        if on_tile && app_fixed(a).is_none() {
            items.push(Item::Resize);
        }
        if metallium_programs::apps::removable(app_id(a)) {
            items.push(Item::Uninstall);
        }
        if app_id(a) != CLOCK_ID {
            items.push(Item::Permissions);
        }
        if !self.tiles.is_empty() {
            items.push(Item::EditHome);
        }
        self.menu = Some(Menu { app: a, at, items, armed: false });
        let _ = self.win.vibrate(20, 70);
        self.draw_over();
    }

    /// A tap on the menu at (x, y): the item there is done; outside it the menu just goes.
    fn menu_tap(&mut self, x: i32, y: i32) {
        let Some(mut menu) = self.menu.take() else { return };
        let r = self.menu_rect(&menu);
        if !r.contains(x, y) {
            return;
        }
        let a = menu.app;
        let Some(&item) = menu.items.get(((y - r.y) / self.row_h()) as usize) else { return };
        match item {
            Item::Pin | Item::Unpin => self.toggle_pin(a),
            Item::Resize => {
                if let Some(i) = self.tiles.iter().position(|t| t.app == a) {
                    self.tiles[i].size = self.tiles[i].size.next();
                    self.repack();
                    self.stale(Some(Page::Start));
                    self.save();
                }
            }
            Item::Uninstall if !menu.armed => {
                // (it takes the app's data with it: asked twice)
                menu.armed = true;
                self.menu = Some(menu);
            }
            Item::Uninstall => {
                if metallium_programs::apps::remove(app_id(a)).is_ok() {
                    println!("[start] {} uninstalled", app_id(a));
                    self.uninstalled(a);
                } else {
                    // (it runs: closed first, and removed when it has ended)
                    let _ = metallium_programs::apps::close(app_id(a));
                    self.removing = Some((a, ticks() + REMOVE_WAIT));
                }
            }
            Item::Permissions => {
                // (Settings comes to the front on that app's page: `sends = app.settings` in the manifest)
                let i = metallium_programs::intents::Intent::new("app.settings").to("settings").data(app_id(a)).foreground(true);
                match metallium_programs::intents::send_through(metallium_programs::ability::PROGRAM_EP_SLOT, &i) {
                    Ok(_) => println!("[start] permissions of {}", app_id(a)),
                    Err(e) => println!("[start] Settings did not take {}'s page ({e:?})", app_id(a)),
                }
            }
            Item::EditHome => {
                let i = self.tiles.iter().position(|t| t.app == a).unwrap_or(0);
                if i < self.tiles.len() {
                    self.slide_to = 0;
                    self.pick_up(i);
                }
            }
        }
    }

    /// The installed apps may have changed: the tiles and the list follow.
    fn apps_changed(&mut self) {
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

    /// The tiles on the screen (or the list's rows) leave one after another as app `a` is started: top and right first, the one tapped last. The window service moves them.
    fn leave(&self, a: u8) {
        let page = self.front();
        let (w, vh) = self.view();
        let top = self.top();
        let mut all: Vec<(Rect, bool)> = match page {
            Page::Start => self.rects.iter().zip(&self.tiles).map(|(r, t)| (*r, t.app == a)).collect(),
            Page::Apps => self.rows.iter().enumerate().map(|(i, row)| (Rect::new(0, self.rows_top() + i as i32 * self.row_h(), w, self.row_h()), *row == Row::App(a))).collect(),
        };
        if page == Page::Start {
            all.push((self.all_apps_rect(), false));
        }
        let (dx, off) = (self.page_x(page), self.scroll(page).offset());
        let shown: Vec<(Rect, bool)> = all.into_iter().map(|(r, t)| (Rect::new(r.x + dx, top + r.y - off, r.w, r.h).intersect(&Rect::new(0, top, w, vh)), t)).filter(|(r, _)| !r.is_empty()).collect();
        for (i, &(r, tapped)) in shown.iter().enumerate() {
            let go = if i + 1 == shown.len() { metallium_window::proto::op::LEAVE_GO } else { 0 };
            // (as a turnstile: the ones furthest from the hinge and highest first, the tapped one after all the others)
            let delay = if tapped { 260 } else { 130 * (w - r.right()).max(0) / w + 60 * (r.y - top) / vh };
            let _ = self.win.leave_tile(self.pieces[0].win, (r.x, r.y, r.w as u32, r.h as u32), delay as u64 | go);
        }
    }

    /// Send the tiles off and start app `a` once they are gone: starting it takes the processor long enough to be seen as a stutter in them.
    fn launch(&mut self, a: u8) {
        if self.starting.is_none() {
            self.leave(a);
            self.starting = Some((a, ticks() + WAVE_TICKS));
        }
    }

    fn start_due(&mut self) {
        let Some((a, _)) = self.starting.filter(|s| ticks() >= s.1) else { return };
        self.starting = None;
        // (the clock is no program: its tile leads to Settings)
        let id = if app_id(a) == CLOCK_ID { "settings" } else { app_id(a) };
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
        self.bar_down = None;
        self.repack();
        self.stale(Some(Page::Start));
        self.draw_over();
        self.draw_held();
    }

    fn leave_edit(&mut self) {
        if self.edit.take().is_some() {
            self.held_at = None;
            self.bar_down = None;
            self.repack();
            self.stale(Some(Page::Start));
            self.save();
            self.draw_over();
        }
    }

    fn pointer(&mut self, page: Page, id: u8, phase: Phase, x: i32, y: i32) {
        let now = ticks();
        let vr = self.view_rect();
        match phase {
            Phase::Down => {
                // (one finger at a time)
                if self.finger.is_some() {
                    return;
                }
                let mut f = Finger { id, page, sx0: x + self.page_x(page), x0: x, y0: y, x, y, t0: now, mode: Mode::Still };
                if let (Page::Start, Some(r)) = (page, self.held_rect()) {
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
                        self.stale(Some(Page::Start));
                        self.draw_held();
                    }
                    Mode::Drag => {
                        self.finger = Some(f);
                        self.drag_to(x, y);
                    }
                    _ => {}
                }
                self.finger = Some(f);
            }
            Phase::Up | Phase::Cancel => {
                let Some(f) = self.finger.filter(|f| f.id == id) else { return };
                self.finger = None;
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
                        self.stale(Some(Page::Start));
                        self.draw_held();
                        self.save();
                    }
                    Mode::Held | Mode::Done => {}
                }
            }
            Phase::Hover => {}
        }
        self.sync();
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
                // (while home is edited a tap takes another tile in hand; one beside the tiles is done)
                if self.edit.is_some() {
                    match self.hit(page, x, y) {
                        Some(Lit::Tile(i)) if Some(i) == self.edit => {}
                        Some(Lit::Tile(i)) => self.pick_up(i),
                        _ => self.leave_edit(),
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
                } else {
                    self.menu_tap(x, y);
                }
                self.draw_over();
                self.sync();
            }
            _ => {}
        }
    }

    fn toggle_pin(&mut self, a: u8) {
        // (one still on its way is finished first)
        self.end_pop();
        if self.tiles.iter().any(|t| t.app == a) {
            self.unpin(a);
            return;
        }
        self.tiles.push(Tile { app: a, size: Size::Medium });
        println!("[start] {} pinned", app_id(a));
        self.repack();
        if let Some(r) = self.rects.last().copied() {
            let g = self.grid().g;
            self.start_scroll.reveal(r.y, r.h + g);
        }
        self.slide_to = 0;
        self.pop = Some(Pop { app: a, t0: None, out: false, removed: false, row: false });
        self.stale(Some(Page::Start));
        self.save();
    }

    /// Take app `a`'s tile off start: where it is in sight it goes first, and the others close up after it.
    fn unpin(&mut self, a: u8) {
        if self.pop.is_some_and(|p| p.app == a && p.out) {
            return;
        }
        self.end_pop();
        let Some(i) = self.tiles.iter().position(|t| t.app == a) else { return };
        println!("[start] {} off start", app_id(a));
        self.pop = Some(Pop { app: a, t0: None, out: true, removed: false, row: false });
        if self.slide != 0 || self.slide_to != 0 {
            self.end_pop(); // (from the list of apps: there is no tile to watch)
        } else {
            // (its window covers it before its place is emptied)
            self.draw_ghost();
            if let Some(r) = self.rects.get(i).copied() {
                self.stale_rect(r);
            }
            self.draw_held();
            self.sync();
            self.start_pop_clock();
        }
    }

    /// Where the tile (or the list's line) coming or going is on the screen.
    fn pop_rect(&self) -> Option<Rect> {
        let p = self.pop?;
        if p.row {
            let i = self.rows.iter().position(|&r| r == Row::App(p.app))?;
            return Some(Rect::new(self.page_x(Page::Apps), self.top() + self.rows_top() + i as i32 * self.row_h() - self.apps_scroll.offset(), self.size.0, self.row_h()));
        }
        let r = *self.rects.get(self.tiles.iter().position(|t| t.app == p.app)?)?;
        Some(Rect::new(r.x, self.top() + r.y - self.start_scroll.offset(), r.w, r.h))
    }

    /// The tile (or line) coming or going, drawn once into its window as it looks on its page (the wallpaper under the tint).
    fn draw_ghost(&mut self) {
        let (Some(p), Some(at)) = (self.pop, self.pop_rect()) else { return };
        let (w, vh) = self.view();
        let r = Rect::new(0, 0, at.w, at.h);
        let (sw, sh) = self.size;
        let (iw, ih) = if sw * PHOTO_H >= sh * PHOTO_W { (sw, sw * PHOTO_H / PHOTO_W) } else { (sh * PHOTO_W / PHOTO_H, sh) };
        let photo = Rect::new((sw - iw) / 2 - at.x, (sh - ih) / 2 - at.y, iw, ih);
        let mut l = CommandList::new();
        if p.row {
            let side = at.h - 2 * (at.h / 10);
            let sq = Rect::new(sw / 24, (at.h - side) / 2, side, side);
            let _ = l.fill_blend(r, BG, 255);
            let _ = l.push_clip(sq);
            let _ = l.blit_scaled(ImageId(PHOTO_ID), photo, 0, 255);
            let _ = l.pop_clip();
            self.app_line(&mut l, p.app, sq, 0, 255);
        } else {
            let Some(i) = self.tiles.iter().position(|t| t.app == p.app) else { return };
            let _ = l.blit_scaled(ImageId(PHOTO_ID), photo, 0, 255);
            let _ = l.fill_round(r, 0, tile_tint(p.app), th().tile_alpha as u32);
            self.live_face(&mut l, r, i);
        }
        let _ = self.win.set_rect(self.ghost, 0, self.top(), w as u32, vh as u32);
        let _ = self.win.set_layer_rect(self.ghost, (at.x, at.y, at.w as u32, at.h as u32));
        self.place_ghost();
        let _ = self.win.draw(self.ghost, &l, false);
    }

    /// The window of what is coming or going: how big and how faded it is now.
    fn place_ghost(&mut self) {
        let (Some(p), Some(r)) = (self.pop, self.pop_rect()) else { return };
        let shown = p.shown(ticks());
        let s = POP_FROM + (1000 - POP_FROM) * shown / 1000;
        let (w, h) = ((r.w as i64 * s / 1000) as i32, (r.h as i64 * s / 1000) as i32);
        let _ = self.win.set_fade(self.ghost, (255 * (1000 - shown) / 1000) as u8);
        let _ = self.win.set_scale(self.ghost, Some((r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w as u32, h as u32)));
    }

    /// App `a` is uninstalled: its tile goes as an unpinned one does, and then the list of apps is read again.
    fn uninstalled(&mut self, a: u8) {
        if self.front() == Page::Apps && self.slide == self.slide_to && self.rows.contains(&Row::App(a)) {
            self.end_pop();
            self.pop = Some(Pop { app: a, t0: None, out: true, removed: true, row: true });
            self.draw_ghost();
            let rh = self.row_h();
            let y = self.rows_top() + self.rows.iter().position(|&r| r == Row::App(a)).unwrap_or(0) as i32 * rh;
            for pc in &mut self.pieces {
                pc.stale |= matches!(pc.at, Some((Page::Apps, k)) if y < (k + 1) * PIECE && y + rh > k * PIECE);
            }
            self.sync();
            self.start_pop_clock();
            return;
        }
        self.unpin(a);
        match self.pop.as_mut().filter(|p| p.app == a && p.out) {
            Some(p) => p.removed = true,
            None => self.apps_changed(), // (it had no tile in sight)
        }
    }

    /// Its window is drawn and the page around it: the movement starts once that has had time to show.
    fn start_pop_clock(&mut self) {
        if let Some(p) = self.pop.as_mut() {
            p.t0 = Some(ticks() + POP_SETTLE);
        }
    }

    /// Move the tile that is coming or going, once start is in its place.
    fn step_pop(&mut self) -> bool {
        let Some(p) = self.pop else { return false };
        let now = ticks();
        if p.t0.is_none() {
            if self.slide != 0 || self.slide_to != 0 || self.start_scroll.moving(now) {
                return false;
            }
            self.draw_ghost();
            self.sync();
            self.start_pop_clock();
            return false;
        }
        if p.done(now) {
            self.end_pop();
        } else {
            self.place_ghost();
        }
        false
    }

    /// The tile has arrived, or gone.
    fn end_pop(&mut self) {
        let Some(p) = self.pop.take() else { return };
        if p.out && !p.row {
            if let Some(i) = self.tiles.iter().position(|t| t.app == p.app) {
                self.tiles.remove(i);
                // (in the editor the next tile comes to hand, so several can go one after another; with none left it is over)
                self.edit = match self.edit {
                    Some(_) if self.tiles.is_empty() => None,
                    Some(e) if e > i => Some(e - 1),
                    Some(e) => Some(e.min(self.tiles.len() - 1)),
                    None => None,
                };
                self.held_at = None;
                self.repack();
                self.save();
            }
        }
        if p.removed {
            self.apps_changed();
        }
        self.stale(if p.row { Some(Page::Apps) } else { Some(Page::Start) });
        self.draw_held();
        self.draw_over();
        // (the page has the tile, or has closed up, before the window goes)
        self.sync();
        let _ = self.win.set_rect(self.ghost, 0, 0, 0, 0);
        let _ = self.win.set_scale(self.ghost, None);
        let _ = self.win.set_fade(self.ghost, 0);
    }

    fn long_press(&mut self, f: Finger) {
        let vr = self.view_rect();
        let _ = self.scroll_mut(f.page).pointer(vr, f.id, Phase::Cancel, f.x, f.y, ticks());
        self.set_lit(f.page, None);
        match (f.page, self.hit(f.page, f.x0, f.y0)) {
            (Page::Start, Some(Lit::Tile(i))) if self.edit.is_none() => {
                self.finger = Some(Finger { mode: Mode::Done, ..f });
                if let (Some(t), Some(r)) = (self.tiles.get(i).copied(), self.rects.get(i).copied()) {
                    self.open_menu(t.app, Rect::new(r.x, r.y - self.start_scroll.offset(), r.w, r.h), true);
                }
            }
            (Page::Apps, Some(Lit::Row(i))) => {
                self.finger = Some(Finger { mode: Mode::Done, ..f });
                if let Some(Row::App(a)) = self.rows.get(i).copied() {
                    let rh = self.row_h();
                    let y = self.rows_top() + i as i32 * rh - self.apps_scroll.offset();
                    self.open_menu(a, Rect::new(0, y, self.view().0, rh), false);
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
        if let Some((a, until)) = self.removing {
            if metallium_programs::apps::remove(app_id(a)).is_ok() {
                println!("[start] {} uninstalled", app_id(a));
                self.removing = None;
                self.uninstalled(a);
            } else if now >= until {
                println!("[start] {} did not close, so it was not uninstalled", app_id(a));
                self.removing = None;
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
                } else if f.y < self.card_h() - self.top() + edge {
                    self.start_scroll.reveal((off - 12).max(0), 1);
                }
                if self.start_scroll.offset() != off {
                    self.drag_to(f.x, f.y);
                    moved = true;
                }
            }
        }
        moved |= self.step_pop();
        if moved {
            self.sync();
        }
        if self.step_card() {
            self.sync();
        }
    }

    fn busy(&self) -> bool {
        let now = ticks();
        (self.turning() && !self.covered) || self.finger.is_some() || self.slide != self.slide_to || self.start_scroll.moving(now) || self.apps_scroll.moving(now) || self.pop.is_some() || self.card.is_some_and(|c| !c.settled)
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
        let t = th();
        let blur = t.picture();
        if self.photo_blur == Some(blur) {
            return;
        }
        if self.photo_of != t.wallpaper || self.photo.is_none() {
            self.photo = wallpaper::photo_bytes(t.wallpaper);
            self.photo_of = t.wallpaper;
            self.photo_base_blur = None;
        }
        let Some(px) = self.photo.as_ref() else { return };
        let t0 = ticks();
        if self.photo_base_blur != Some(blur.0) {
            self.photo_base = blurred(px, blur.0, self.size.0);
            self.photo_base_blur = Some(blur.0);
        }
        let mut img = self.photo_base.clone();
        wallpaper::vivid(&mut img, blur.1);
        wallpaper::styled(&mut img, blur.2, blur.3);
        // (the wallpaper itself first: it is what is seen, under home's tiles and every app's Magic; the other windows' copies after it)
        let made = ticks() - t0;
        match self.win.upload_image(self.wall, PHOTO_ID, PHOTO_W, PHOTO_H, &img) {
            Ok(()) => {
                self.photo_blur = Some(blur);
                println!("[start] wallpaper blurred {}, vibrancy {}, style {}: made in {made} ticks, shown after {}", blur.0, blur.1, blur.2, ticks() - t0);
            }
            Err(e) => println!("[start] wallpaper not uploaded: {e:?}"),
        }
        // (while a colour is being dragged the next is already there: its round makes the copies)
        if self.win.theme().is_ok_and(|n| n.shown().picture() != blur) {
            return;
        }
        self.over_photo = self.win.upload_image(self.over, PHOTO_ID, PHOTO_W, PHOTO_H, &img).is_ok();
        let _ = self.win.upload_image(self.ghost, PHOTO_ID, PHOTO_W, PHOTO_H, &img);
        let _ = self.win.upload_image(self.held, PHOTO_ID, PHOTO_W, PHOTO_H, &img);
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
        self.edit = None;
        self.bar_down = None;
        self.held_at = None;
        self.repack();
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
            Event::FrameDone { window } if window == self.touch.0 => self.card_start(),
            Event::Configure { window, state, .. } if window == self.touch.0 => {
                let covered = state & 1 == 0;
                if self.covered && !covered {
                    // (back in sight: what changed meanwhile)
                    self.load_live();
                }
                self.covered = covered;
                if covered {
                    self.leave_edit();
                }
            }
            Event::Configure { window, w: cw, h: ch, .. } if window == self.wall.0 => {
                let mut again = false;
                if (cw as i32, ch as i32) != self.size && cw > 0 {
                    self.size = (cw as i32, ch as i32);
                    again = true;
                }
                again |= self.new_look();
                if again {
                    self.layout();
                }
            }
            Event::Pointer { window, id, phase, x, y } => {
                let top = self.top();
                if self.card.is_some_and(|c| c.win.0 == window) {
                    self.card_pointer(phase, x, y);
                } else if window == self.over.0 {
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

    /// The system's look, read again (at a CONFIGURE and now and then): whether it is another.
    fn new_look(&mut self) -> bool {
        match self.win.theme() {
            Ok(t) if Some(t) != *THEME.lock() => {
                println!("[start] a new look");
                *THEME.lock() = Some(t);
                true
            }
            _ => false,
        }
    }

    fn refresh(&mut self) {
        if self.new_look() {
            self.layout();
        }
        self.apps_changed();
        self.load_live();
    }

    fn save(&self) {
        let mut t = String::from("v 2\n");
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
        // (a layout from before the clock: it gets the clock once; unpinned, it then stays off)
        if t.starts_with("v 1") {
            if let Some(a) = intern(CLOCK_ID) {
                self.tiles.push(Tile { app: a, size: Size::Wide });
            }
        }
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
    for _ in 0..POOL + 4 {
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
    let ghost = made.pop()?;
    let _ = win.set_title(ghost, "Tile coming or going");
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
            photo_of: 0,
        photo_base: Vec::new(),
        photo_base_blur: None,
        touch,
        pieces,
        held,
        over,
        ghost,
        held_layer: None,
        over_at: None,
        bar_down: None,
        card: None,
        under: 0,
        shift: 0,
        over_photo: false,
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
        live: Vec::new(),
        live_seq: None,
        faces: Vec::new(),
        covered: false,
        minute: -1,
        starting: None,
        edit: None,
        held_at: None,
        grab: (0, 0),
        swap_at: None,
        menu: None,
        pop: None,
        removing: None,
        letters: false,
    };
    let _ = refresh_apps();
    if ui.load() {
        ui.tiles.retain(|t| app_present(t.app));
    } else {
        // the first start: every installed app pinned as a medium tile, Settings first
        let mut apps = present_apps();
        apps.sort_by_key(|&a| (app_id(a) != CLOCK_ID, app_id(a) != "settings"));
        ui.tiles = apps.into_iter().map(|app| Tile { app, size: if app_id(app) == CLOCK_ID { Size::Wide } else { Size::Medium } }).collect();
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
            ui.layout();
            if ui.photo.is_none() {
                println!("[start] no wallpaper file");
            }
            println!("[start] up; {} tiles; apps: {}", ui.tiles.len(), present_apps().iter().map(|&a| app_id(a)).collect::<Vec<_>>().join(", "));
            let mut listed = ticks();
            loop {
                let busy = ui.busy() || ui.starting.is_some();
                // (at rest an event ends the wait at once; only the list of apps is looked at now and then)
                let rest = if ui.live.is_empty() || ui.covered { 25 } else { 5 };
                if let Ok(e) = timeout(if busy { 1 } else { rest }, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.step();
                ui.start_due();
                ui.turn_tiles();
                if !ui.busy() && ui.edit.is_none() && ticks().saturating_sub(listed) >= 200 {
                    listed = ticks();
                    ui.refresh();
                }
            }
        });
    }
}

metallium_app!(Start);
