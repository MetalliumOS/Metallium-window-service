//! home: the home screen (the launcher, `role = launcher`) on the window service: the photo wallpaper (an image uploaded to the service), pages that slide sideways (three at first: a clock
//! widget and icons, glass cards, more icons; a pinch in shows them all, with buttons to add a page or delete one, up to six), the dock (a row of pinned apps at the bottom, with nothing behind them, that stays while the pages slide), and the app drawer, a glass card pulled up from the
//! lower half of the screen. The pages and the dock are under the apps; the drawer is an overlay. The status bar and the shade are `systemui`'s.
//! The apps are the installed programs that have windows (the program manager's list, `metallium_programs::apps`): a tap starts one, or brings it back to the front. An app that
//! is installed later is put on the first free place; one that is uninstalled leaves the home screen.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use metallium_draw::{CommandList, FaceId, ImageId, Measure, Rect};
use metallium_draw_soft::SoftMeasure;
use metallium_programs::sync::Mutex;
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::*;
use metallium_window::os::Windows;
use metallium_window::proto::{card_progress, recents_card_width, Event, GlassSpec, Kind, Phase, ShadowSpec, MAX_GLASS};
use metallium_window::ui::{self, Ink, Theme};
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

/// The most pages there can be, and how many there are at first.
const MAX_PAGES: usize = 6;
const FIRST_PAGES: usize = 3;
const LAYOUT_PATH: &str = "/data/home-layout";

/// The installed apps as the home screen knows them, for the whole session: an app's number (`Item::App`) is its place here, which never changes; an app that was uninstalled stays
/// (not `present`) so that numbers are never reused. Ids and names live as long as the program (a few bytes an app).
struct AppInfo {
    id: &'static str,
    name: &'static str,
    color: u32,
    present: bool,
}

static APPS: Mutex<Vec<AppInfo>> = Mutex::new(Vec::new());

/// The system's look (the window service's), for every drawing of the home screen: read at the start and again when it changes.
static THEME: Mutex<Option<Theme>> = Mutex::new(None);

fn th() -> Theme {
    THEME.lock().unwrap_or_default()
}

/// Text strengths of the look: the primary, dim and disabled ones.
fn primary() -> u32 {
    Ink::Primary.alpha(&th())
}
fn dim() -> u32 {
    Ink::Dim.alpha(&th())
}
fn disabled() -> u32 {
    Ink::Disabled.alpha(&th())
}

/// The icons' colours: an app gets one from its id, so it keeps it.
const PALETTE: [u32; 12] = [0x2EC4B6, 0x3A86FF, 0xFB5607, 0xFFB703, 0xFF006E, 0x8338EC, 0x06D6A0, 0xEF476F, 0x118AB2, 0x7209B7, 0x2A9D8F, 0xF77F00];

fn leak(s: &str) -> &'static str {
    alloc::boxed::Box::leak(String::from(s).into_boxed_str())
}

/// The number of the app `id` (made when it is first seen: from the program manager's list, or a layout that names it).
fn intern(id: &str) -> Option<u8> {
    let mut apps = APPS.lock();
    if let Some(i) = apps.iter().position(|a| a.id == id) {
        return Some(i as u8);
    }
    if apps.len() >= 255 {
        return None;
    }
    let h = id.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    let id = leak(id);
    apps.push(AppInfo { id, name: id, color: PALETTE[h as usize % PALETTE.len()], present: false });
    Some(apps.len() as u8 - 1)
}

fn app_name(a: u8) -> &'static str {
    APPS.lock().get(a as usize).map_or("?", |a| a.name)
}

fn app_id(a: u8) -> &'static str {
    APPS.lock().get(a as usize).map_or("", |a| a.id)
}

fn app_color(a: u8) -> u32 {
    APPS.lock().get(a as usize).map_or(0x8D99AE, |a| a.color)
}

fn app_present(a: u8) -> bool {
    APPS.lock().get(a as usize).is_some_and(|a| a.present)
}

/// The installed apps, in the program manager's order (the drawer's).
fn present_apps() -> Vec<u8> {
    APPS.lock().iter().enumerate().filter(|(_, a)| a.present).map(|(i, _)| i as u8).collect()
}

/// Ask the program manager which apps are installed. True when that changed (an app came, went, or was renamed); `None` when it did not answer.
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

/// An app's icon in the square `r`: its colour, and the first letter of its name (the typeface has no images of the apps yet).
fn app_square(l: &mut CommandList, r: Rect, a: u8, alpha: u32) {
    let _ = l.fill_round(r, r.w / 4, app_color(a), alpha);
    if r.w < 40 {
        return;
    }
    let first: String = app_name(a).chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
    let face = if r.w >= 170 { FaceId::Display } else if r.w >= 90 { FaceId::Large } else { FaceId::Title };
    let b = SoftMeasure.label_bounds(face, 0, 0, &first);
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, th().ink, alpha, &first);
}

/// The names' alpha at rest.
const NAME_ALPHA: u32 = 245;

/// An icon's name, centred on `cx`: a label (the caption face, 12 sp, as Android's launcher).
fn icon_name(l: &mut CommandList, cx: i32, y: i32, name: &str, alpha: u32) {
    if alpha == 0 {
        return;
    }
    let b = SoftMeasure.label_bounds(FaceId::Caption, 0, 0, name);
    let _ = l.label(cx - b.w / 2 - b.x, y, FaceId::Caption, th().ink, alpha, name);
}

/// `s` in the middle of `r`, measured.
fn centred(l: &mut CommandList, r: Rect, face: FaceId, alpha: u32, s: &str) {
    let b = SoftMeasure.label_bounds(face, 0, 0, s);
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, th().ink, alpha, s);
}

/// Icons in a grid inside `r` (a rectangle of the list's own coordinates): a rounded square and its name under it. `pressed` is drawn smaller; `left` is how much of
/// them shows, thousandths (1000: all; less while the drawer fades into recents).
fn icons(l: &mut CommandList, r: Rect, cols: i32, apps: &[u8], pressed: Option<usize>, left: u32) {
    let rows = (apps.len() as i32 + cols - 1) / cols;
    let (cw, ch) = (r.w / cols, r.h / rows.max(1));
    // (the icon leaves room for its name under it, in a cell of any shape)
    let s = cw.min(ch) * 6 / 10;
    for (i, &a) in apps.iter().enumerate() {
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let size = if pressed == Some(i) { s - 10 } else { s };
        let (x, y) = (r.x + col * cw + (cw - size) / 2, r.y + row * ch + (ch - s) / 4 + (s - size) / 2);
        app_square(l, Rect::new(x, y, size, size), a, 255 * left / 1000);
        icon_name(l, r.x + col * cw + cw / 2, y + s + 14 + (s - size) / 2, app_name(a), NAME_ALPHA * left / 1000);
    }
}

/// What a place on a page holds: an app (its number in [`APPS`]) or a folder (its number in `Ui::folders`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    App(u8),
    Folder(u8),
}

struct Folder {
    name: String,
    apps: Vec<u8>,
}

/// The icon grid of a page: four columns, two rows, a place for each (a place can be empty: taking an icon away leaves a gap, as on Android).
const COLS: i32 = 4;
/// The icon grid's rows: they reach from under the first card's place down to the dock (five on the phone's 1080 x 2340 screen; the grid was two rows once, and nothing
/// could be put on the lower half of a page).
/// (a page keeps six rows of places: the home screen has five of them with its dock, the sixth one lying where the dock is, and all six when the look says it has no dock)
const ROWS: i32 = 6;
const SLOTS: usize = (COLS * ROWS) as usize;
/// The rows of the icon grid that show now: the dock takes the sixth one's place.
fn rows() -> i32 {
    if th().dock() {
        ROWS - 1
    } else {
        ROWS
    }
}
const FOLDER_MAX: usize = 9;
/// The dock's places, and its row in [`Slots`] (after the pages'): a page's grid of which only the first row is used.
const DOCK_SLOTS: usize = 4;
const DOCK: usize = MAX_PAGES;
/// How long a finger stays still before it is a long press (ticks of 10 ms).
const HOLD_TICKS: u64 = 45;
/// How long an icon in the hand stays over a folder before the folder opens for it (ticks of 10 ms).
const FOLDER_DWELL_TICKS: u64 = 40;
/// How long the overview takes to open or close (ticks of 10 ms).
/// How long a folder takes to open out of its icon or go back into it (ticks of 10 ms).
const FOLDER_TICKS: u64 = 24;
/// Closing, below this (thousandths of the way from the icon) the folder fades out instead of only shrinking.
const FOLDER_FADE: i32 = 500;
/// How long a menu takes to close: as an app's menu does (the toolkit's), its text and glass fading the whole way.
const MENU_CLOSE_TICKS: u64 = 18;
const OV_TICKS: u64 = 28;
/// How far a finger may wander before the touch is a swipe and not a press (pixels: a finger that stays is never quite still).
const SLOP: i32 = 24;
const MENU_ITEM_H: i32 = ui::MENU_ITEM_H;
const MENU_ITEMS: [&str; 1] = ["New folder"];

/// The cards of each page, in order from the top: none. (The built-in demo cards (a clock, weather, calendar, now playing) are gone; the cards' places, moving and saving
/// stay for the apps' widgets to come.)
fn default_cards() -> Vec<Vec<u8>> {
    alloc::vec![Vec::new(); MAX_PAGES]
}

/// Which pages have an icon grid: every page (a page without one was only for the demo cards).
fn default_grids() -> [bool; MAX_PAGES] {
    [true; MAX_PAGES]
}

/// The places of each page, then the dock's ([`DOCK`]).
type Slots = [[Option<Item>; SLOTS]; MAX_PAGES + 1];

/// How many places page `p` (or the dock) has.
/// How a page (or the dock, `d`) is named in the layout file.
fn page_name(p: usize) -> String {
    if p == DOCK {
        String::from("d")
    } else {
        format!("{p}")
    }
}

fn places(p: usize) -> usize {
    if p == DOCK {
        DOCK_SLOTS
    } else {
        (COLS * rows()) as usize
    }
}

/// A new layout: the installed apps on the first page, then the third (the second has the cards), in the drawer's order; the dock is empty until the user puts apps on it.
fn default_slots() -> Slots {
    let mut s: Slots = [[None; SLOTS]; MAX_PAGES + 1];
    // (five rows of places, whether the home screen has a dock or not: the same first layout either way)
    let five = (COLS * (ROWS - 1)) as usize;
    let places = (0..five).map(|i| (0, i)).chain((0..five).map(|i| (2, i)));
    for (a, (page, i)) in present_apps().into_iter().zip(places) {
        s[page][i] = Some(Item::App(a));
    }
    s
}

/// The dock's grid on the screen: a page's grid at the bottom (the same icons and spacing; only its first row is used, the others would be under the screen's edge).
/// The height of SystemUI's navigation bar at the screen's bottom (`systemui.rs`, `layout_gestures`: the same reckoning): the dock and the panels end above it.
fn nav_h(h: i32) -> i32 {
    (h / 18).max(48)
}

fn dock_grid(w: i32, h: i32) -> Rect {
    // (the grid's next row, on the screen: the dock lines up with the pages' icons, a row's pitch under their last row)
    let pitch = row_pitch(w, h);
    Rect::new(w / 20, top_bar_h(h) + grid_rect(w, h).bottom(), w * 9 / 10, pitch * rows())
}

/// The size of an icon in a grid inside `r`, and the cell's width and height.
fn cell_geometry(r: Rect) -> (i32, i32, i32) {
    let (cw, ch) = (r.w / COLS, r.h / rows());
    (cw, ch, cw.min(ch) * 6 / 10)
}

/// The rounded square of place `i` of the grid `r` (at its full size).
fn slot_rect(r: Rect, i: usize) -> Rect {
    let (cw, ch, s) = cell_geometry(r);
    let (col, row) = (i as i32 % COLS, i as i32 / COLS);
    Rect::new(r.x + col * cw + (cw - s) / 2, r.y + row * ch + (ch - s) / 4, s, s)
}

/// The place of the grid `r` under (x, y), if any.
fn slot_at(r: Rect, x: i32, y: i32) -> Option<usize> {
    if !r.contains(x, y) {
        return None;
    }
    let (col, row) = (((x - r.x) * COLS / r.w.max(1)).clamp(0, COLS - 1), ((y - r.y) * rows() / r.h.max(1)).clamp(0, rows() - 1));
    Some((row * COLS + col) as usize)
}

/// An app's or a folder's icon in the square `r` (a folder: a translucent square with the first four apps in it).
fn item_icon(l: &mut CommandList, r: Rect, item: Item, folders: &[Folder]) {
    match item {
        Item::App(a) => app_square(l, r, a, 255),
        Item::Folder(_) => {
            // (where it has no glass pane under it, see `folder_panes`: the app drawer's tint, a little stronger since nothing is blurred under it)
            let _ = l.fill_round(r, r.w / 4, th().tint, 150);
            let _ = folders;
        }
    }
}

/// The glass under the folders of grid `r` (a page's or the dock's, in its window's coordinates): the rounded squares of its folders, but the one in the finger.
fn folder_panes(r: Rect, cells: &[Option<Item>; SLOTS], hidden: Option<usize>) -> Vec<Rect> {
    (0..(COLS * rows()) as usize).filter(|&i| matches!(cells[i], Some(Item::Folder(_))) && hidden != Some(i)).map(|i| slot_rect(r, i)).collect()
}

/// A folder's frosted glass: the app drawer's.
fn folder_glass(r: Rect) -> GlassSpec {
    th().glass((r.w / 4).clamp(1, 255))
}

fn item_name<'a>(item: Item, folders: &'a [Folder]) -> &'a str {
    match item {
        Item::App(a) => app_name(a),
        Item::Folder(f) => folders.get(f as usize).map_or("Folder", |f| f.name.as_str()),
    }
}

/// A page's icons: `pressed` is drawn smaller, `hidden` is the place whose icon is in the finger (an empty outline stays), `target` is the place the finger is over (lit). `names`: the
/// names under them (none in the overview of the pages).
#[allow(clippy::too_many_arguments)]
/// `glassed`: how many of its folders (the first ones) have a glass pane under them, and so nothing drawn of their own.
fn slot_icons(l: &mut CommandList, r: Rect, cells: &[Option<Item>; SLOTS], folders: &[Folder], pressed: Option<usize>, hidden: Option<usize>, target: Option<usize>, names: u32, glassed: usize) {
    let mut nfolder = 0;
    let (cw, _, s) = cell_geometry(r);
    for i in 0..(COLS * rows()) as usize {
        let full = slot_rect(r, i);
        if target == Some(i) {
            let g = s / 6;
            let _ = l.fill_round(full.inflate(g), s / 4 + g, th().ink, 70);
        }
        let Some(item) = cells[i] else { continue };
        if hidden == Some(i) {
            let _ = l.fill_round(full, s / 4, th().ink, 28);
            continue;
        }
        let size = if pressed == Some(i) { s - 10 } else { s };
        let ir = Rect::new(full.x + (s - size) / 2, full.y + (s - size) / 2, size, size);
        let glass = matches!(item, Item::Folder(_)) && {
            nfolder += 1;
            nfolder <= glassed
        };
        if !glass {
            item_icon(l, ir, item, folders);
        }
        icon_name(l, full.x + s / 2, full.y + s + 14 + (s - size) / 2, item_name(item, folders), names);
        let _ = cw;
    }
}

fn glass_card(_radius_div: i32, r: Rect) -> GlassSpec {
    // (the blur look of the shade: no rim, no refraction, no highlight; the GPU shades it in a few milliseconds)
    th().glass(r.h / 6)
}

/// The icon grid of a page (in the page's coordinates): the same place on every page that has one, under the clock's first place. Its rows are close together; cards snap to them.
fn grid_rect(w: i32, sh: i32) -> Rect {
    let cw = w * 9 / 10;
    Rect::new(w / 20, sh / 40 + sh / 7 + sh / 50, cw, row_pitch(w, sh) * rows())
}

/// The height of one row of the icon grid.
/// as wide as a cell and a third as tall, or less on a short screen: the grid's rows and the dock's under them all fit above the navigation bar.
fn row_pitch(w: i32, h: i32) -> i32 {
    let room = h - nav_h(h) - top_bar_h(h) - (h / 40 + h / 7 + h / 50);
    (w * 9 / 10 / COLS * 13 / 10).min(room / ROWS).max(1)
}

/// The height of the status bar over the home screen (`Ui::layout`'s `bar_h`).
fn top_bar_h(h: i32) -> i32 {
    (h / 28).max(40)
}

/// Where card `id` is at first (page coordinates): the clock on the first page, then the three of the second page one under the other.
fn card_base(id: u8, w: i32, sh: i32) -> Rect {
    let (cw, gap, x) = (w * 9 / 10, sh / 50, w / 20);
    let a = Rect::new(x, sh / 40, cw, (sh / 6).max(170));
    let b = Rect::new(x, a.bottom() + gap, cw, (sh / 8).max(160));
    let c = Rect::new(x, b.bottom() + gap, cw, (sh / 8).max(160));
    match id {
        0 => Rect::new(x, sh / 40, cw, sh / 7),
        1 => a,
        2 => b,
        _ => c,
    }
}

/// The strip of the page area a page's window covers (top, height, in the page area's coordinates): just its grid of icons, so that moving the window by hand costs the compositor
/// that much and not the whole page (a page without icons keeps a token strip).
fn page_band(w: i32, sh: i32) -> (i32, i32) {
    let g = grid_rect(w, sh);
    ((g.y - 24).max(0), g.h + 48)
}

/// What a page's own window draws: its icons (the cards are windows of their own).
#[allow(clippy::too_many_arguments)]
fn page_list(w: i32, sh: i32, cells: &[Option<Item>; SLOTS], folders: &[Folder], pressed: Option<usize>, hidden: Option<usize>, target: Option<usize>, names: u32) -> CommandList {
    let mut l = CommandList::new();
    let gr = grid_rect(w, sh);
    let (y0, _) = page_band(w, sh);
    slot_icons(&mut l, Rect::new(gr.x, gr.y - y0, gr.w, gr.h), cells, folders, pressed, hidden, target, names, MAX_GLASS - 1);
    l
}

/// Where the pages are in the overview: each as wide as the app drawer and from its top down to the buttons (the whole height: the overview has no dock under it), side by side a screen's width apart, the chosen one `sel` in the
/// drawer's place and the others off the screen (`off` pixels further right while a finger drags them); and its two buttons, Add page and Delete page, under the page.
fn overview_rects(n: usize, sel: usize, off: i32, w: i32, h: i32, bar_h: i32) -> (Vec<Rect>, Rect, Rect) {
    let d = panel_card(w, h, bar_h);
    let gap = d.x;
    let bh = (h / 16).max(110);
    let bw = (d.w - gap) / 2;
    let by = d.bottom() - bh;
    let add = Rect::new(d.x, by, bw, bh);
    let del = Rect::new(d.x + bw + gap, by, d.w - bw - gap, bh);
    let c = Rect::new(d.x, d.y, d.w, by - gap - d.y);
    let v = (0..n.max(1) as i32).map(|p| Rect::new(c.x + (p - sel as i32) * w + off, c.y, c.w, c.h)).collect();
    (v, add, del)
}

/// How long the overview's pages take to settle on one after a swipe (ticks of 10 ms).
const OV_SNAP_TICKS: u64 = 22;

/// The soft shadow under the panels that lie over the home screen (cards, folders, menus, the drawer, the overview's pages and buttons), `k` thousandths of its full strength
/// (in a few steps: the compositor keeps a picture for each).
fn panel_shadow(k: i32) -> Option<ShadowSpec> {
    let step = (k.clamp(0, 1000) * 6 + 999) / 1000;
    // (light from the top left: under and right of the panel only; the fade's tail is all but gone where it would reach past the left and top edges)
    (step > 0).then(|| ShadowSpec { spread: 34, alpha: (56 * step / 6) as u8, dx: 22, dy: 28 })
}

fn button_glass(r: Rect) -> GlassSpec {
    th().glass(r.h / 3)
}

/// What the card window of page `p` shows, in its own coordinates: the cards of the page are `panes` (also in its coordinates).
fn card_list(_ids: &[u8], _panes: &[Rect], _hidden: Option<u8>) -> CommandList {
    // (no card has a picture of its own now: the demo cards are gone, the apps' widgets will draw here)
    CommandList::new()
}

/// The box round some cards (in the page's coordinates), and the cards in the box's own; `None` for no cards.
fn card_group(cards: &[Rect]) -> Option<(Rect, Vec<Rect>)> {
    let first = *cards.first()?;
    let bbox = cards.iter().fold(first, |a, c| a.union(c));
    Some((bbox, cards.iter().map(|c| Rect::new(c.x - bbox.x, c.y - bbox.y, c.w, c.h)).collect()))
}

/// A panel over the whole home screen (the overview's): a gap to the sides, the status bar and the bottom.
fn panel_card(w: i32, h: i32, bar_h: i32) -> Rect {
    // (as wide as a card in recents)
    let g = (w - recents_card_width(w)) / 2;
    let top = bar_h + g;
    Rect::new(g, top, w - 2 * g, h - nav_h(h) - top - g)
}

/// How long the drawer takes to slide down when back or home closes it (ticks of 10 ms).
const DRAWER_CLOSE_TICKS: u64 = 30;

/// The drawer's card on the screen when it is all the way up: as a panel, but ending a gap above the dock, which stays in sight under it (no dock: the whole panel).
fn drawer_card(w: i32, h: i32, bar_h: i32) -> Rect {
    let p = panel_card(w, h, bar_h);
    // (with no dock the drawer has the whole panel: down to the navigation bar)
    if !th().dock() {
        return p;
    }
    let bottom = dock_grid(w, h).y - p.x;
    Rect::new(p.x, p.y, p.w, (bottom - p.y).max(1))
}

/// Where the drawer's apps are (the card's own coordinates), and in how many columns.
fn drawer_grid(cw: i32, ch: i32) -> (Rect, i32) {
    let cols = if cw > ch { 8 } else { 4 };
    // (under the title)
    let top = 175;
    let n = present_apps().len().max(1) as i32;
    (Rect::new(cw / 20, top, cw * 9 / 10, (ch - top - 40).min(((n + cols - 1) / cols) * (cw / cols * 6 / 10 + 120))), cols)
}

/// The app of the drawer under (x, y) (the card's own coordinates): its cell, as `icons` lays them out.
fn drawer_app_at(cw: i32, ch: i32, x: i32, y: i32) -> Option<u8> {
    let (g, cols) = drawer_grid(cw, ch);
    if !g.contains(x, y) {
        return None;
    }
    let apps = present_apps();
    let rows = (apps.len() as i32 + cols - 1) / cols;
    let (cellw, cellh) = (g.w / cols, g.h / rows.max(1));
    let i = ((y - g.y) / cellh.max(1)) * cols + (x - g.x) / cellw.max(1);
    (i >= 0 && (i as usize) < apps.len()).then(|| apps[i as usize])
}

/// The drawer's picture (the card's own coordinates): the title and every app.
/// The drawer's picture; `left` as for [`icons`].
fn drawer_list(cw: i32, ch: i32, left: u32) -> CommandList {
    let mut l = CommandList::new();
    if left == 0 {
        return l;
    }
    let _ = l.label(cw / 12, 44, FaceId::Display, th().ink, primary() * left / 1000, "Apps");
    let (g, cols) = drawer_grid(cw, ch);
    let apps = present_apps();
    if apps.is_empty() {
        let _ = l.label(cw / 12, g.y + 20, FaceId::Body, th().ink, dim(), "No apps installed");
    }
    icons(&mut l, g, cols, &apps, None, left);
    l
}

/// The long-press menu: its rectangle on the screen for a finger at (fx, fy).
fn menu_rect(w: i32, h: i32, bar_h: i32, fx: i32, fy: i32, items: usize) -> Rect {
    let (mw, mh) = (w * 56 / 100, items as i32 * MENU_ITEM_H + 24);
    let x = (fx - mw / 2).clamp(20, (w - mw - 20).max(20));
    let y = if fy - mh - 40 >= bar_h + 10 { fy - mh - 40 } else { (fy + 40).min(h - nav_h(h) - mh - 20) };
    Rect::new(x, y, mw, mh)
}

/// A menu's picture; `left`: how much of its text shows, thousandths (less as it fades closing).
fn menu_list(r: Rect, labels: &[&str], enabled: &[bool], left: u32) -> CommandList {
    let mut l = CommandList::new();
    for (i, t) in labels.iter().enumerate() {
        let on = enabled.get(i).copied().unwrap_or(true);
        let ink = if on { primary() } else { disabled() };
        let b = SoftMeasure.label_bounds(ui::MENU_FACE, 0, 0, t);
        let _ = l.label(r.w / 12, 12 + i as i32 * MENU_ITEM_H + (MENU_ITEM_H - b.h) / 2 - b.y, ui::MENU_FACE, th().ink, ink * left / 1000, t);
    }
    l
}

/// The bar at the top that an icon in the finger is dropped on to take it off the home screen.
fn remove_rect(w: i32, bar_h: i32) -> Rect {
    Rect::new(w / 4, bar_h + 30, w / 2, 110)
}

fn remove_list(r: Rect, hot: bool) -> CommandList {
    let mut l = CommandList::new();
    if hot {
        let _ = l.fill_round(Rect::new(0, 0, r.w, r.h), r.h / 2, 0xE63946, 170);
    }
    centred(&mut l, Rect::new(0, 0, r.w, r.h), FaceId::Title, primary(), "Remove");
    l
}

/// An open folder: its name, then its apps; over its icon (`at`, in the screen's coordinates), as far as the screen lets it.
fn folder_rect(w: i32, h: i32, bar_h: i32, n: usize, name: &str, at: Rect) -> Rect {
    let cell = folder_cell(w, h);
    let (cols, rows) = folder_shape(n);
    // (as wide as its columns of apps, and its name: a folder of one app is narrow)
    let pw = (cols * cell + cell / 2).max(ui::measure(FaceId::Display, name).0 + cell / 2).min(w - w / 10);
    let ph = FOLDER_TOP + rows * (cell * 7 / 6) + 60;
    let (cx, cy) = (at.x + at.w / 2, at.y + at.h / 2);
    let x = (cx - pw / 2).clamp(w / 20, (w - w / 20 - pw).max(w / 20));
    let y = (cy - ph / 2).clamp(bar_h + 10, (h - nav_h(h) - 20 - ph).max(bar_h + 10));
    Rect::new(x, y, pw, ph)
}

/// Where an open folder's apps start, under its name.
const FOLDER_TOP: i32 = 165;

/// The width of a column of an open folder (its apps' cells are a little taller than wide).
fn folder_cell(w: i32, h: i32) -> i32 {
    (w * 88 / 100).min(h * 50 / 100) * 12 / 14 / 3
}

/// An open folder of `n` apps: its columns (up to three, as many as it has apps) and rows.
fn folder_shape(n: usize) -> (i32, i32) {
    let n = n as i32;
    (n.clamp(1, 3), ((n + 2) / 3).max(1))
}

/// The open folder `r` drawn as it is when it is `s.w` wide, faded to `alpha` (0..255): its apps' squares only (its words are too small to read by then). Drawn for each
/// frame of the end of its closing: a picture that small costs little to draw again, and the compositor cannot fade a window.
fn folder_fade_list(r: Rect, s: Rect, apps: &[u8], cell: i32, alpha: u8) -> CommandList {
    let mut l = CommandList::new();
    let (g, cols, rows) = folder_grid(r, apps.len(), cell);
    let (cw, ch) = (g.w / cols, g.h / rows.max(1));
    let size = cw.min(ch) * 6 / 10;
    let k = |v: i32| v * s.w / r.w.max(1);
    let kh = |v: i32| v * s.h / r.h.max(1);
    for (i, a) in apps.iter().enumerate() {
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let (x, y) = (g.x + col * cw + (cw - size) / 2, g.y + row * ch + (ch - size) / 4);
        let q = Rect::new(k(x), kh(y), k(size).max(1), kh(size).max(1));
        app_square(&mut l, q, *a, alpha as u32);
    }
    l
}

/// Where the apps of an open folder are (the panel's own coordinates, `cell` from [`folder_cell`]): the grid, centred across the panel, its columns and rows.
fn folder_grid(r: Rect, n: usize, cell: i32) -> (Rect, i32, i32) {
    let (cols, rows) = folder_shape(n);
    (Rect::new((r.w - cols * cell) / 2, FOLDER_TOP, cols * cell, rows * (cell * 7 / 6)), cols, rows)
}

/// The app of an open folder of `n` apps under (x, y) (the panel's own coordinates): its index.
fn folder_app_at(r: Rect, n: usize, cell: i32, x: i32, y: i32) -> Option<usize> {
    let (g, cols, rows) = folder_grid(r, n, cell);
    if !g.contains(x, y) {
        return None;
    }
    let i = ((y - g.y) / (g.h / rows).max(1)) * cols + (x - g.x) / (g.w / cols).max(1);
    (i >= 0 && (i as usize) < n).then_some(i as usize)
}

/// An open folder with room among its apps at `hole` for an icon in the hand (`r` sized for one app more).
fn folder_hole_list(r: Rect, f: &Folder, cell: i32, hole: usize) -> CommandList {
    let mut l = CommandList::new();
    let _ = l.label(cell / 4, 40, FaceId::Display, th().ink, primary(), &f.name);
    let n = f.apps.len() + 1;
    let (g, cols, rows) = folder_grid(r, n, cell);
    let (cw, ch) = (g.w / cols, g.h / rows.max(1));
    let s = cw.min(ch) * 6 / 10;
    for (i, &a) in f.apps.iter().enumerate() {
        let k = if i >= hole { i + 1 } else { i } as i32;
        let (col, row) = (k % cols, k / cols);
        let (x, y) = (g.x + col * cw + (cw - s) / 2, g.y + row * ch + (ch - s) / 4);
        app_square(&mut l, Rect::new(x, y, s, s), a, 255);
        icon_name(&mut l, g.x + col * cw + cw / 2, y + s + 14, app_name(a), NAME_ALPHA);
    }
    l
}

/// Where among the apps of an open folder (sized for `n` apps and one more) an icon at (x, y) (the panel's own coordinates) would go.
fn folder_insert_at(r: Rect, n: usize, cell: i32, x: i32, y: i32) -> usize {
    let (g, cols, rows) = folder_grid(r, n + 1, cell);
    let col = ((x - g.x) / (g.w / cols).max(1)).clamp(0, cols - 1);
    let row = ((y - g.y) / (g.h / rows).max(1)).clamp(0, rows - 1);
    ((row * cols + col) as usize).min(n)
}

fn folder_list(r: Rect, f: &Folder, cell: i32) -> CommandList {
    let mut l = CommandList::new();
    let _ = l.label(cell / 4, 40, FaceId::Display, th().ink, primary(), &f.name);
    if !f.apps.is_empty() {
        let (g, cols, _) = folder_grid(r, f.apps.len(), cell);
        icons(&mut l, g, cols, &f.apps, None, 1000);
    }
    l
}

/// A panel (a folder or a menu) growing out of where it came from (`at`, on the screen: the folder's icon, or round the finger) to its rectangle `r`, open, or going back.
#[derive(Clone, Copy, PartialEq)]
enum PanPhase {
    Opening,
    Open,
    Closing,
}

#[derive(Clone, Copy)]
struct PopAnim {
    t0: u64,
    phase: PanPhase,
    at: Rect,
    r: Rect,
    radius: i32,
    /// The folder shown (its apps are drawn in the fade), or a menu.
    folder: Option<usize>,
    /// A menu's items and which can be chosen (its text is drawn again, fading, as it closes).
    items: Option<(&'static [&'static str], [bool; 2])>,
    /// Closing, once it fades: the size its fading picture is drawn at (in its own window, scaled from there).
    fade: Option<Rect>,
}

impl PopAnim {
    /// How long this step of it takes: a menu closes as quickly as an app's does.
    fn ticks(&self) -> u64 {
        if self.phase == PanPhase::Closing && self.items.is_some() { MENU_CLOSE_TICKS } else { FOLDER_TICKS }
    }
}

/// What the long press is on and what the finger took.
#[derive(Clone, Copy)]
struct Hold {
    x0: i32,
    y0: i32,
    t0: u64,
    page: usize,
    slot: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Hover {
    None,
    Remove,
    /// A place of a page or of the dock: (page or [`DOCK`], place).
    Slot(usize, usize),
    /// The folder opened under the finger, and the place among its apps where the icon would go.
    InFolder(usize, usize),
}

#[derive(Clone, Copy)]
struct Drag {
    /// Where the icon was taken from (a page or [`DOCK`]).
    page: usize,
    /// The page shown under the finger now (the icon can be carried to another page).
    cur: usize,
    from: usize,
    item: Item,
    fx: i32,
    fy: i32,
    size: i32,
    hover: Hover,
    /// Taken out of an open folder (the folder, the app's place in it): it has no place on a page, and goes back into the folder if it is not put anywhere.
    folder: Option<(usize, usize)>,
    /// Taken from the app drawer: a copy of the app, with no place to leave; put nowhere, it is just gone (the app stays in the drawer).
    drawer: bool,
}

/// A card in the hand: its page, which card, where the finger took it (from the card's top), its size and place across, and whether it is over the Remove bar.
#[derive(Clone, Copy)]
struct CardDrag {
    page: usize,
    id: u8,
    oy: i32,
    ox: i32,
    x: i32,
    w: i32,
    h: i32,
    remove: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Pop {
    None,
    /// The menu of a long press on the page, at this rectangle.
    Menu(usize, Rect),
    /// An open folder, at this rectangle.
    Folder(usize, Rect),
    /// Every page at once (a pinch in), this one chosen: the Delete button takes it away, a touch on it shows it.
    Overview(usize),
}

/// A second finger while the first is down: its id, its place on the screen, its last event (window, place in it), and how far from the first it came down (squared). It is only
/// watched: the first finger's swipe or press goes on, and the two make a pinch only once they have come closer (see `check_pinch`).
#[derive(Clone, Copy)]
struct Second {
    id: u8,
    at: (i32, i32),
    raw: (u8, i32, i32),
    d0: i64,
}

fn isqrt(v: i64) -> i64 {
    let mut r = 0i64;
    while (r + 1) * (r + 1) <= v {
        r += 1;
    }
    r
}

fn dist2(a: (i32, i32), b: (i32, i32)) -> i64 {
    let (dx, dy) = ((a.0 - b.0) as i64, (a.1 - b.1) as i64);
    dx * dx + dy * dy
}

#[derive(Clone, Copy, PartialEq)]
enum Touch {
    None,
    /// On a page: where the finger went down (screen), the scroll then, and whether it has decided to slide sideways.
    Page { x0: i32, y0: i32, scroll0: i32, sideways: Option<bool>, p: usize },
    /// On the dock or the drawer: where it went down (that window's y), how far the drawer was open then, and whether it has moved.
    Drawer { y0: i32, open0: i32, moved: bool },
    /// An icon is in the finger (`Ui::drag`).
    Drag,
}

struct Ui {
    win: Windows,
    wall: Window,
    /// The icon strip of each page (those past `npages` are not used), how many pages there are, and which have an icon grid.
    pages: [Window; MAX_PAGES],
    npages: usize,
    page_grid: [bool; MAX_PAGES],
    second: Option<Second>,
    /// The two fingers made a pinch: the rest of them is not a touch of the screen.
    pinched: bool,
    /// The first finger's last place on the screen (a second one may make a pinch with it), and where a finger went down in the overview.
    fpos: Option<(i32, i32)>,
    ov_down: Option<(i32, i32)>,
    /// The overview's pages dragged sideways by a finger (pixels right of their places), whether this touch drags them, and the settling after it lets go: since when, from where.
    ov_off: i32,
    ov_drag: bool,
    /// How many glass panes each page's window has in use (its folders' and pane 0), so that only those are cleared.
    fpanes: [usize; MAX_PAGES],
    ov_snap: Option<(u64, i32)>,
    /// The overview opening (`true`) or closing, since this tick.
    ov_anim: Option<(u64, bool)>,
    /// The overview fading out as recents' home card shrinks with the finger (thousandths of the way, as last drawn): it is gone, and the home screen as it was,
    /// once the card is a card.
    ov_fade: Option<i32>,
    /// The drawer fading out in the same way (it was open when recents came up).
    dr_fade: Option<i32>,
    /// A menu or folder closing in the same way, and how far open it was when the card took it.
    pop_fade: Option<i32>,
    pop_from: i32,
    /// The alpha of the names under the pages' icons: `NAME_ALPHA` at rest, none in the overview, in between while it opens or closes (`place_overview`).
    name_alpha: u32,
    /// A folder opening out of its icon (true) or going back into it (false), since then; and where that icon is on the screen.
    pan: Option<PopAnim>,
    /// Where the menu's window is (its touches come in its own coordinates; an app taken out of a folder is held by a finger that stays with it).
    menu_at: (i32, i32),
    /// The Remove bar at the top while something is in the hand (its own window: the menu's may still be closing then).
    barw: Window,
    /// A closing panel's fade: drawn small once it starts, then only scaled and drawn again fainter.
    fadew: Window,
    /// A finger staying on the open drawer (where, in the card's coordinates, and since when): a long press on an app opens its menu.
    dhold: Option<(i32, i32, u64)>,
    /// The same on an open folder (the panel's coordinates): a long press on an app takes it out.
    fhold: Option<(i32, i32, u64)>,
    /// An icon in the hand over a folder's place (page, place) since a tick: the folder opens for it after [`FOLDER_DWELL_TICKS`].
    fdwell: Option<(usize, usize, u64)>,
    /// The glass cards, each a window of its own that the machine keeps as a picture while the pages slide: (page, number on the page, window, home place on the screen).
    cards: Vec<(usize, Window, Rect)>,
    /// The cards each page shows (see `default_cards`), and the card in the hand.
    card_ids: Vec<Vec<u8>>,
    /// Where a card was put (its top, in thousandths of the screen height, in the page's coordinates); `None` is its first place.
    card_y: [Option<i32>; 4],
    cdrag: Option<CardDrag>,
    /// The finger's last place down the screen, while a card is in the hand.
    dragy: i32,
    /// A card in the hand is held at the left (-1) or right (1) edge since this tick.
    edge: Option<(i32, u64)>,
    dock: Window,
    drawer: Window,
    /// The long-press menu, the "remove" bar and an open folder (one at a time), and the icon in the finger: overlays like the drawer, so that they lie over the pages' pictures.
    menu: Window,
    dragw: Window,
    /// The faint pane that shows where a card in the hand would land, and where (page coordinates).
    ghost: Window,
    ghost_y: Option<i32>,
    slots: Slots,
    folders: Vec<Folder>,
    folder_seq: u32,
    hold: Option<Hold>,
    drag: Option<Drag>,
    pop: Pop,
    /// The rest of a finger that closed a menu is not a touch of the screen.
    swallow: bool,
    /// The finger that is on the screen (its id), if one is.
    finger: Option<u8>,
    size: (i32, i32),
    bar_h: i32,
    /// How far the pages are slid (pixels from page 0's place; a page is the screen's width), where they are going.
    scroll: i32,
    scroll_to: i32,
    /// How far up the drawer reaches (pixels), where it is going, and the last values sent to the service.
    open: i32,
    open_to: i32,
    /// The drawer is being closed by back or home: when, and how far open it was (it slides down over `DRAWER_CLOSE_TICKS`, eased, instead of the halving steps).
    dr_close: Option<(u64, i32)>,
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
    shown_page: usize,
    minute: i64,
    /// The apps the home screen has seen (kept with the layout): one that is not among them yet is put on a free place when it is installed.
    known: Vec<&'static str>,
}

impl Ui {
    /// The dock's window: the whole width, from the top of its icons to the bottom of the screen (a swipe up on it pulls the drawer).
    /// The dock's window where it is, `down` pixels lower (the overview's opening sinks it); nowhere when the look says the home screen has no dock.
    fn place_dock(&self, down: i32) {
        let d = self.dock_rect();
        if th().dock() {
            let _ = self.win.set_rect(self.dock, d.0, d.1 + down, d.2 as u32, d.3 as u32);
        } else {
            let _ = self.win.set_rect(self.dock, 0, 0, 0, 0);
        }
    }

    fn dock_rect(&self) -> (i32, i32, i32, i32) {
        let (w, h) = self.size;
        let y = dock_grid(w, h).y;
        (0, y, w, h - y)
    }

    /// How far the drawer is pulled when it is all the way up: from the bottom of the screen to the card's top.
    fn open_max(&self) -> i32 {
        let (w, h) = self.size;
        h - drawer_card(w, h, self.bar_h).y
    }

    fn page_now(&self) -> usize {
        let w = self.size.0.max(1);
        (((self.scroll + w / 2) / w).clamp(0, self.npages as i32 - 1)) as usize
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        self.bar_h = top_bar_h(h);
        self.place_dock(0);
        let _ = self.win.clear_glass(self.dock, 0);
        for k in 0..self.cards.len() {
            let (p, win, _) = self.cards[k];
            let group = if p < self.npages { card_group(&self.card_rects(p)) } else { None };
            let Some((bbox, panes)) = group else {
                // (every card of the page is removed, or there is no such page: the window has no size and does not slide)
                for i in 0..4 {
                    let _ = self.win.clear_glass(win, i);
                }
                let _ = self.win.clear_page(win);
                let _ = self.win.set_rect(win, 0, 0, 0, 0);
                self.cards[k].2 = Rect::default();
                continue;
            };
            let home = Rect::new(bbox.x, bbox.y + self.bar_h, bbox.w, bbox.h);
            self.cards[k].2 = home;
            let _ = self.win.set_page(win, k as u8, (home.x, home.y, home.w as u32, home.h as u32));
            for i in 0..4 {
                match panes.get(i) {
                    Some(c) => {
                        let _ = self.win.set_glass(win, i, (c.x, c.y, c.w, c.h), glass_card(0, *c));
                    }
                    None => {
                        let _ = self.win.clear_glass(win, i);
                    }
                }
            }
        }
        // the icon strips: pages of the pager too (kept with transparency: they have no glass), each at its home place, which is the screen's left edge
        self.slides = self.cards.iter().copied().filter(|c| !c.2.is_empty()).collect();
        for p in 0..MAX_PAGES {
            if p >= self.npages || !self.page_grid[p] {
                let _ = self.win.clear_page(self.pages[p]);
                let _ = self.win.set_rect(self.pages[p], 0, 0, 0, 0);
                continue;
            }
            let (by, bh) = page_band(w, h);
            let home = Rect::new(0, self.bar_h + by, w, bh);
            let _ = self.win.set_page(self.pages[p], (MAX_PAGES + p) as u8, (home.x, home.y, home.w as u32, home.h as u32));
            self.slides.push((p, self.pages[p], home));
        }
        self.sent_cx = Vec::new();
        self.placed = false;
        // the drawer: a card whose picture (kept by the compositor) is made once at its place when it is all the way up, blurred and tinted; while it is pulled the window is that picture, moved
        let c = drawer_card(w, h, self.bar_h);
        let _ = self.win.set_layer_slide(self.drawer, (c.x, c.y, c.w as u32, c.h as u32), 56);
        let g = th().glass(56);
        let _ = self.win.set_glass(self.drawer, 0, (0, 0, c.w, c.h), g);
        self.sent_open = -1;
        self.place_pages();
        // (nothing is scaled or has a pane but in the overview; this comes after the windows are placed, so that none shows at its own place for a moment)
        for p in 0..MAX_PAGES {
            let _ = self.win.clear_glass(self.pages[p], 0);
            let _ = self.win.set_scale(self.pages[p], None);
        }
        for k in 0..self.cards.len() {
            let _ = self.win.set_scale(self.cards[k].1, None);
        }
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
            let cur = (self.scroll / w.max(1)).clamp(0, self.npages as i32 - 1) as usize;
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
            let c = drawer_card(w, h, self.bar_h);
            let _ = self.win.set_rect(self.drawer, c.x, h - self.open, c.w as u32, c.h as u32);
        }
    }

    /// The dock: its icons and their names over the wallpaper, nothing behind them.
    fn draw_dock(&mut self) {
        let (w, h) = self.size;
        let (pressed, hidden, target) = self.marks(DOCK);
        let g = dock_grid(w, h);
        let mut l = CommandList::new();
        let gr = Rect::new(g.x, 0, g.w, g.h);
        slot_icons(&mut l, gr, &self.slots[DOCK], &self.folders, pressed, hidden, target, NAME_ALPHA, 4);
        // (the dock has no glass of its own: all its panes are its folders')
        let panes = folder_panes(gr, &self.slots[DOCK], hidden);
        for i in 0..4 {
            match panes.get(i) {
                Some(&f) => {
                    let _ = self.win.set_glass(self.dock, i, (f.x, f.y, f.w, f.h), folder_glass(f));
                }
                None => {
                    let _ = self.win.clear_glass(self.dock, i);
                }
            }
        }
        let _ = self.win.draw(self.dock, &l, false);
    }

    /// The place of page `p` (or the dock) shown pressed, the one whose icon is in the hand, and the one the icon in the hand is over.
    fn marks(&self, p: usize) -> (Option<usize>, Option<usize>, Option<usize>) {
        let pressed = self.pressed.filter(|x| x.0 == p).map(|x| x.1);
        let hidden = self.drag.filter(|d| d.page == p && d.folder.is_none() && !d.drawer).map(|d| d.from);
        // (not on a folder: it opens for the icon instead)
        let target = self.drag.and_then(|d| match d.hover {
            Hover::Slot(q, t) if q == p && !matches!(self.slots[q][t], Some(Item::Folder(_))) => Some(t),
            _ => None,
        });
        (pressed, hidden, target)
    }

    fn draw_page(&mut self, p: usize) {
        if p == DOCK {
            self.draw_dock();
            return;
        }
        let (w, h) = self.size;
        let (pressed, hidden, target) = self.marks(p);
        if p < self.npages && self.page_grid[p] {
            // (the overview shows the pages small: their icons without names, which fade as it opens and closes)
            let names = self.name_alpha;
            // the folders' glass: panes 1 and on of the page's window (pane 0 is the page's own in the overview); the panes a page used before and no longer needs go
            let gr = grid_rect(w, h);
            let (y0, _) = page_band(w, h);
            let panes = folder_panes(Rect::new(gr.x, gr.y - y0, gr.w, gr.h), &self.slots[p], hidden);
            let used = (panes.len() + 1).min(MAX_GLASS);
            let before = core::mem::replace(&mut self.fpanes[p], used);
            for i in 1..used.max(before) {
                match panes.get(i - 1) {
                    Some(&f) => {
                        let _ = self.win.set_glass(self.pages[p], i, (f.x, f.y, f.w, f.h), folder_glass(f));
                    }
                    None => {
                        let _ = self.win.clear_glass(self.pages[p], i);
                    }
                }
            }
            let _ = self.win.draw(self.pages[p], &page_list(w, h, &self.slots[p], &self.folders, pressed, hidden, target, names), false);
        }
    }

    /// The grid of page `p` (or the dock's) in the screen's coordinates.
    fn grid_on_screen(&self, p: usize) -> Option<Rect> {
        let (w, h) = self.size;
        if p == DOCK {
            return Some(dock_grid(w, h));
        }
        if p >= self.npages || !self.page_grid[p] {
            return None;
        }
        let g = grid_rect(w, h);
        Some(Rect::new(g.x, g.y + self.bar_h, g.w, g.h))
    }

    /// The place of page `p` (or the dock) under (x, y) on the screen.
    fn slot_hit(&self, p: usize, x: i32, y: i32) -> Option<usize> {
        self.grid_on_screen(p).and_then(|g| slot_at(g, x, y)).filter(|&i| i < places(p) && !self.under_card(p, i))
    }

    /// Whether place `i` of page `p` lies under one of the page's cards (nothing is put there).
    fn under_card(&self, p: usize, i: usize) -> bool {
        if p == DOCK || p >= self.npages {
            return false;
        }
        let (w, h) = self.size;
        let g = grid_rect(w, h);
        let (cw, ch, _) = cell_geometry(g);
        let cell = Rect::new(g.x + (i as i32 % COLS) * cw, g.y + (i as i32 / COLS) * ch, cw, ch);
        self.card_rects(p).iter().any(|r| !r.intersect(&cell).is_empty())
    }

    /// The page to show for `p`: itself, or for the dock the page that is shown now.
    fn page_for(&self, p: usize) -> usize {
        if p == DOCK {
            self.page_now()
        } else {
            p
        }
    }

    // ---- long press: the menu, taking icons, folders

    /// The open menu or folder closes: it goes back where it came from (see `step`); anything else (the overview) at once.
    fn close_pop(&mut self) {
        if self.pop != Pop::None {
            let back = matches!(self.pop, Pop::Menu(..) | Pop::Folder(..));
            self.pop = Pop::None;
            match self.pan {
                Some(mut a) if back && a.phase != PanPhase::Closing => {
                    // (closed while still opening: it goes back from where it got to)
                    let done = if a.phase == PanPhase::Opening { (ticks().saturating_sub(a.t0) * 1000 / FOLDER_TICKS).min(1000) } else { 1000 };
                    a.phase = PanPhase::Closing;
                    a.t0 = ticks().saturating_sub((1000 - done) * a.ticks() / 1000);
                    self.pan = Some(a);
                }
                Some(_) => {}
                None => self.hide_menu(),
            }
        }
        self.ov_anim = None;
        self.fhold = None;
    }

    /// The menu's window put away at once (a panel still closing is gone).
    fn hide_menu(&mut self) {
        self.pan = None;
        // (each window's size goes first, then its scale: no frame shows it unscaled)
        let _ = self.win.set_rect(self.fadew, 0, 0, 0, 0);
        let _ = self.win.set_scale(self.fadew, None);
        let _ = self.win.clear_glass(self.fadew, 0);
        self.set_menu_rect(Rect::new(0, 0, 0, 0));
        let _ = self.win.set_scale(self.menu, None);
        let _ = self.win.clear_glass(self.menu, 0);
        let _ = self.win.clear_glass(self.menu, 1);
    }

    fn set_menu_rect(&mut self, r: Rect) {
        self.menu_at = (r.x, r.y);
        let _ = self.win.set_rect(self.menu, r.x, r.y, r.w as u32, r.h as u32);
    }

    /// Whether a panel is growing or going back (touches wait for it).
    fn pan_moving(&self) -> bool {
        self.pan.is_some_and(|a| a.phase != PanPhase::Open)
    }

    /// A panel at `r` with the picture `list`, growing out of `at` (on the screen).
    fn show_panel(&mut self, r: Rect, radius: i32, list: &CommandList, at: Rect, folder: Option<usize>, items: Option<(&'static [&'static str], [bool; 2])>) {
        self.hide_menu();
        self.set_menu_rect(r);
        let _ = self.win.draw(self.menu, list, false);
        // (it grows out of `at`: the panel's picture, drawn once, made smaller by the compositor, as the overview's pages are; see `step`)
        self.pan = Some(PopAnim { t0: ticks(), phase: PanPhase::Opening, at, r, radius, folder, items, fade: None });
        self.place_pan(0);
    }

    /// A long press on the page's empty part: the menu.
    fn open_menu(&mut self, page: usize, fx: i32, fy: i32) {
        let (w, h) = self.size;
        let r = menu_rect(w, h, self.bar_h, fx, fy, MENU_ITEMS.len());
        let enabled = self.menu_enabled(page);
        self.pop = Pop::Menu(page, r);
        let on = [enabled.first().copied().unwrap_or(true), enabled.get(1).copied().unwrap_or(true)];
        self.show_panel(r, 40, &menu_list(r, &MENU_ITEMS, &enabled, 1000), Rect::new(fx - r.w / 10, fy - r.h / 10, r.w / 5, r.h / 5), None, Some((&MENU_ITEMS, on)));
    }

    /// Which entries of the open menu can be chosen.
    fn menu_enabled(&self, page: usize) -> Vec<bool> {
        Vec::from([self.free_place(page).is_some()])
    }

    /// Where the cards of page `p` are, in the page's coordinates, in the order of `card_ids`.
    fn card_rects(&self, p: usize) -> Vec<Rect> {
        let (w, h) = self.size;
        self.card_ids[p]
            .iter()
            .filter_map(|&id| {
                let mut r = card_base(id, w, h);
                if let Some(y) = self.card_y[id as usize % 4] {
                    r.y = y * h / 1000;
                }
                Some(r)
            })
            .collect()
    }

    /// Where a card (page `p`, card `id`, which may be on another page now) dropped with its top at `want` (page coordinates) lands: the nearest row of the icon grid that is on the page and clear of
    /// the other cards and of the icons.
    fn settle_card(&self, p: usize, id: u8, want: i32) -> Option<i32> {
        let (w, h) = self.size;
        let ch = card_base(id, w, h).h;
        let gap = h / 50;
        let mut obstacles: Vec<Rect> = Vec::new();
        for (k, r) in self.card_rects(p).into_iter().enumerate() {
            if self.card_ids[p][k] != id {
                obstacles.push(r);
            }
        }
        let g = grid_rect(w, h);
        if self.page_grid[p] {
            // (the rows of the icon grid that have icons in them: a card goes in the others)
            let ch_row = g.h / rows();
            for row in 0..rows() as usize {
                if self.slots[p][row * COLS as usize..(row + 1) * COLS as usize].iter().any(|c| c.is_some()) {
                    obstacles.push(Rect::new(g.x, g.y + row as i32 * ch_row, g.w, ch_row));
                }
            }
        }
        let d = self.dock_rect();
        let max_y = (d.1 - self.bar_h - gap - ch).max(0);
        let pitch = row_pitch(w, h).max(1);
        let first = -((g.y).div_euclid(pitch));
        (first..first + max_y / pitch + 3)
            .map(|k| g.y + k * pitch)
            .filter(|&y| y >= 0 && y <= max_y && obstacles.iter().all(|o| y + ch + gap / 2 <= o.y || y >= o.bottom() + gap / 2))
            .min_by_key(|&y| (y - want).abs())
    }

    /// Where the cards of `page` are on the screen.
    fn card_screen_rects(&self, page: usize) -> Vec<Rect> {
        let Some(k) = self.cards.iter().position(|c| c.0 == page) else { return Vec::new() };
        let home = self.cards[k].2;
        let Some((_, panes)) = card_group(&self.card_rects(page)) else { return Vec::new() };
        panes.iter().map(|c| Rect::new(home.x + c.x, home.y + c.y, c.w, c.h)).collect()
    }

    /// The Remove bar at the top, while something is in the hand (its own window).
    fn show_remove_bar(&mut self) {
        let rr = remove_rect(self.size.0, self.bar_h);
        let _ = self.win.set_rect(self.barw, rr.x, rr.y, rr.w as u32, rr.h as u32);
        let _ = self.win.set_glass(self.barw, 0, (0, 0, rr.w, rr.h), th().glass(rr.h / 2));
        let _ = self.win.draw(self.barw, &remove_list(rr, false), false);
    }

    /// A long press on an app of the open folder `f` (at `r`), at (x, y) in the panel's coordinates: the app is taken out, and is in the hand as an icon taken from a page is.
    fn folder_lift(&mut self, f: usize, r: Rect, x: i32, y: i32) {
        let n = self.folders.get(f).map_or(0, |fo| fo.apps.len());
        let Some(i) = folder_app_at(r, n, folder_cell(self.size.0, self.size.1), x, y) else { return };
        let app = self.folders[f].apps.remove(i);
        self.close_pop();
        let (w, h) = self.size;
        let (fx, fy) = (r.x + x, r.y + y);
        let size = slot_rect(dock_grid(w, h), 0).w * 12 / 10;
        let p = self.page_now();
        self.drag = Some(Drag { page: p, cur: p, from: usize::MAX, item: Item::App(app), fx, fy, size, hover: Hover::None, folder: Some((f, i)), drawer: false });
        self.touch = Touch::Drag;
        let mut l = CommandList::new();
        item_icon(&mut l, Rect::new(size / 24, size / 24, size * 11 / 12, size * 11 / 12), Item::App(app), &self.folders);
        let _ = self.win.draw(self.dragw, &l, false);
        let _ = self.win.set_rect(self.dragw, fx - size / 2, fy - size / 2, size as u32, size as u32);
        self.show_remove_bar();
        self.draw_folder_icons(f);
        println!("[home] {} taken out of folder {}", app_id(app), f);
    }

    /// The pages (and the dock) that show the folder `f`'s icon are drawn again (it shows the folder's first apps).
    fn draw_folder_icons(&mut self, f: usize) {
        for p in (0..self.npages).chain([DOCK]) {
            if self.slots[p].contains(&Some(Item::Folder(f as u8))) {
                self.draw_page(p);
            }
        }
    }

    /// A long press on the open drawer at (x, y) (the card's coordinates): on an app, a copy of it is in the hand, the drawer goes down, and the app can be put on a
    /// page or the dock (as an icon taken from a page is; let go anywhere else, nothing happens).
    fn drawer_lift(&mut self, x: i32, y: i32) {
        let (w, h) = self.size;
        let c = drawer_card(w, h, self.bar_h);
        let Some(app) = drawer_app_at(c.w, c.h, x, y) else { return };
        // (the drawer goes down at once: the pages and the dock are where it goes)
        self.open_to = 0;
        let (fx, fy) = (c.x + x, c.y + y);
        let size = slot_rect(dock_grid(w, h), 0).w * 12 / 10;
        let p = self.page_now();
        self.drag = Some(Drag { page: p, cur: p, from: usize::MAX, item: Item::App(app), fx, fy, size, hover: Hover::None, folder: None, drawer: true });
        self.touch = Touch::Drag;
        let mut l = CommandList::new();
        item_icon(&mut l, Rect::new(size / 24, size / 24, size * 11 / 12, size * 11 / 12), Item::App(app), &self.folders);
        let _ = self.win.draw(self.dragw, &l, false);
        let _ = self.win.set_rect(self.dragw, fx - size / 2, fy - size / 2, size as u32, size as u32);
        println!("[home] {} taken from the drawer", app_id(app));
    }

    /// A tap on an app: the program manager starts it (or brings it back to the front), and the window service shows it over the home screen.
    fn launch(&mut self, a: u8) {
        let id = app_id(a);
        match metallium_programs::apps::launch(id) {
            Ok(()) => println!("[home] tap: {id} started"),
            Err(e) => println!("[home] tap: {id} not started ({e:?})"),
        }
    }

    /// Ask the program manager which apps are installed; when that changed, the home screen follows: what was uninstalled leaves it, what is new goes on a free place.
    fn refresh(&mut self) {
        match refresh_apps() {
            Some(true) => {
                self.tidy();
                self.place_new();
                self.draw_all();
                self.save();
                println!("[home] apps: {}", present_apps().iter().map(|&a| app_id(a)).collect::<Vec<_>>().join(", "));
            }
            Some(false) => {}
            None => println!("[home] the program manager did not list the apps"),
        }
    }

    /// Apps that are not installed (any more) leave the pages, the dock and the folders.
    fn tidy(&mut self) {
        for p in 0..=DOCK {
            for i in 0..SLOTS {
                if let Some(Item::App(a)) = self.slots[p][i] {
                    if !app_present(a) {
                        self.slots[p][i] = None;
                    }
                }
            }
        }
        for f in &mut self.folders {
            f.apps.retain(|a| app_present(*a));
        }
    }

    /// Apps the home screen has not seen before go on the first free place (an app the user took off the home screen is not put back: it is in the drawer).
    fn place_new(&mut self) {
        for a in present_apps() {
            let id = app_id(a);
            if self.known.contains(&id) {
                continue;
            }
            self.known.push(id);
            let on_home = self.slots.iter().flatten().any(|c| *c == Some(Item::App(a))) || self.folders.iter().any(|f| f.apps.contains(&a));
            if !on_home {
                if let Some((q, i)) = self.free_place(0) {
                    self.slots[q][i] = Some(Item::App(a));
                }
            }
        }
    }

    /// The folder `f`, whose icon is at place `i` of page `p` (or the dock), opens over its icon.
    fn open_folder(&mut self, f: usize, p: usize, i: usize) {
        let (w, h) = self.size;
        let at = self.grid_on_screen(p).map_or(Rect::new(w / 2, h / 2, 0, 0), |g| slot_rect(g, i));
        let Some(fo) = self.folders.get(f) else { return };
        let r = folder_rect(w, h, self.bar_h, fo.apps.len(), &fo.name, at);
        let list = folder_list(r, fo, folder_cell(w, h));
        self.pop = Pop::Folder(f, r);
        self.show_panel(r, 48, &list, at, Some(f), None);
    }

    /// The folder at place `t` of page `q` opens under the icon in the hand, with room for it where the finger is: it is dropped in the folder as it is in its place.
    fn open_folder_for_drop(&mut self, q: usize, t: usize) {
        let Some(mut d) = self.drag else { return };
        let Some(Item::Folder(f)) = self.slots[q][t] else { return };
        let f = f as usize;
        if self.pop != Pop::None || d.hover != Hover::Slot(q, t) {
            return;
        }
        let (w, h) = self.size;
        let at = self.grid_on_screen(q).map_or(Rect::new(w / 2, h / 2, 0, 0), |g| slot_rect(g, t));
        let Some(fo) = self.folders.get(f) else { return };
        let cell = folder_cell(w, h);
        let r = folder_rect(w, h, self.bar_h, fo.apps.len() + 1, &fo.name, at);
        let hole = folder_insert_at(r, fo.apps.len(), cell, d.fx - r.x, d.fy - r.y);
        let list = folder_hole_list(r, fo, cell, hole);
        self.pop = Pop::Folder(f, r);
        self.show_panel(r, 48, &list, at, Some(f), None);
        d.hover = Hover::InFolder(f, hole);
        self.drag = Some(d);
        self.draw_page(q);
        println!("[home] folder {f} opened for the icon in the hand");
    }

    /// The panel `t` thousandths of the way from where it came from (0: the size of `at`, over it, its glass clear) to its place (1000). Closing, the last part of the way
    /// (below `FOLDER_FADE`) is drawn again small for each frame, fading out (a folder's apps as squares, a menu as its glass only).
    fn place_pan(&mut self, t: i32) {
        let Some(a) = self.pan else { return };
        let (at, r) = (a.at, a.r);
        let lerp = |x: i32, y: i32| x + (y - x) * t / 1000;
        let s = Rect::new(lerp(at.x, r.x), lerp(at.y, r.y), lerp(at.w, r.w).max(1), lerp(at.h, r.h).max(1));
        if let (PanPhase::Closing, Some((labels, on))) = (a.phase, a.items) {
            // (a menu fades in its own window, the whole way as an app's does: it keeps its size (it is only scaled), so its text is drawn again, fainter, with its
            // glass thinning to nothing)
            let fade = t.clamp(0, 1000);
            let _ = self.win.set_scale(self.menu, Some((s.x, s.y, s.w as u32, s.h as u32)));
            let g = { let th = th(); GlassSpec { blur: lerp(0, th.blur as i32) as u8, tint_alpha: (lerp(20 * th.tint_alpha as i32 / 70, th.tint_alpha as i32) * fade / 1000) as u8, ..th.glass(a.radius) } };
            let _ = self.win.set_glass(self.menu, 0, (0, 0, r.w, r.h), g);
            let _ = self.win.set_shadow(self.menu, 0, panel_shadow(t * fade / 1000));
            let _ = self.win.draw(self.menu, &menu_list(r, labels, &on, fade as u32), false);
            return;
        }
        if a.phase == PanPhase::Closing && t < FOLDER_FADE {
            // (the fade: all there where it starts, nothing at the end; in its own window, so that no frame shows the panel's window half changed (its size and its picture
            // come in separate requests): the fading picture is drawn at the size where the fade starts, and scaled into place from then on. While it has no size it
            // shows nothing: its picture, scale and glass are given first and its size last, so it comes whole)
            let fade = t.max(0) * 1000 / FOLDER_FADE;
            let first = a.fade.is_none();
            let s0 = a.fade.unwrap_or(s);
            if first {
                self.pan = Some(PopAnim { fade: Some(s0), ..a });
            }
            let own = Rect::new(0, 0, s0.w, s0.h);
            let g = { let t = th(); GlassSpec { blur: (t.blur as i32 * fade / 1000) as u8, tint_alpha: (t.tint_alpha as i32 * fade / 1000) as u8, ..t.glass((a.radius * s0.w / r.w.max(1)).clamp(1, 255)) } };
            let _ = self.win.set_glass(self.fadew, 0, (0, 0, s0.w, s0.h), g);
            let _ = self.win.set_shadow(self.fadew, 0, panel_shadow(fade));
            let list = match a.folder {
                Some(f) => {
                    let apps = self.folders.get(f).map(|fo| fo.apps.clone()).unwrap_or_default();
                    folder_fade_list(r, own, &apps, folder_cell(self.size.0, self.size.1), (255 * fade / 1000) as u8)
                }
                None => CommandList::new(),
            };
            let _ = self.win.draw(self.fadew, &list, false);
            let _ = self.win.set_scale(self.fadew, Some((s.x, s.y, s.w as u32, s.h as u32)));
            if first {
                let _ = self.win.set_rect(self.fadew, s.x, s.y, s0.w as u32, s0.h as u32);
                // (the panel's own window goes only now, over it its fading copy)
                self.set_menu_rect(Rect::new(0, 0, 0, 0));
                let _ = self.win.set_scale(self.menu, None);
                let _ = self.win.clear_glass(self.menu, 0);
            }
            return;
        }
        if t >= 1000 {
            let _ = self.win.set_scale(self.menu, None);
        } else {
            let _ = self.win.set_scale(self.menu, Some((s.x, s.y, s.w as u32, s.h as u32)));
        }
        let g = { let t = th(); GlassSpec { blur: lerp(0, t.blur as i32) as u8, tint_alpha: lerp(20 * t.tint_alpha as i32 / 70, t.tint_alpha as i32) as u8, ..t.glass(a.radius) } };
        let _ = self.win.set_glass(self.menu, 0, (0, 0, r.w, r.h), g);
        let _ = self.win.set_shadow(self.menu, 0, panel_shadow(t));
    }

    /// An empty place: on `page` first, then on the pages after it, then on those before it (of those that have a grid).
    fn free_place(&self, page: usize) -> Option<(usize, usize)> {
        let order = (page..self.npages).chain(0..page.min(self.npages));
        for q in order {
            if self.grid_on_screen(q).is_some() {
                if let Some(i) = (0..places(q)).find(|&i| self.slots[q][i].is_none() && !self.under_card(q, i)) {
                    return Some((q, i));
                }
            }
        }
        None
    }

    fn menu_action(&mut self, page: usize, item: usize) {
        match item {
            0 => {
                if let (Some((q, i)), true) = (self.free_place(page), self.folders.len() < 250) {
                    self.folder_seq += 1;
                    let name = if self.folder_seq == 1 { String::from("Folder") } else { format!("Folder {}", self.folder_seq) };
                    self.folders.push(Folder { name, apps: Vec::new() });
                    self.slots[q][i] = Some(Item::Folder(self.folders.len() as u8 - 1));
                    self.draw_page(q);
                    // (the page that has the new folder comes into view)
                    self.scroll_to = self.page_for(q) as i32 * self.size.0;
                    self.save();
                }
            }
            _ => {}
        }
        self.close_pop();
    }

    /// The finger has stayed on a place: an icon is taken up, an empty place opens the menu.
    fn long_press(&mut self, hd: Hold) {
        println!("[home] long press at {},{} on page {} place {:?}", hd.x0, hd.y0, hd.page, hd.slot);
        if let Some(item) = hd.slot.and_then(|i| self.slots[hd.page][i]) {
            let from = hd.slot.unwrap_or(0);
            if self.pressed.take().is_some() {
                // (drawn again below with the place left empty)
            }
            let Some(g) = self.grid_on_screen(hd.page) else { return };
            let size = slot_rect(g, from).w * 12 / 10;
            self.drag = Some(Drag { page: hd.page, cur: self.page_for(hd.page), from, item, fx: hd.x0, fy: hd.y0, size, hover: Hover::None, folder: None, drawer: false });
            self.touch = Touch::Drag;
            let mut l = CommandList::new();
            item_icon(&mut l, Rect::new(size / 24, size / 24, size * 11 / 12, size * 11 / 12), item, &self.folders);
            let _ = self.win.draw(self.dragw, &l, false);
            let _ = self.win.set_rect(self.dragw, hd.x0 - size / 2, hd.y0 - size / 2, size as u32, size as u32);
            self.show_remove_bar();
            self.draw_page(hd.page);
        } else {
            self.touch = Touch::None;
            let hit = self.card_screen_rects(hd.page).iter().position(|r| hd.x0 >= r.x && hd.x0 < r.right() && hd.y0 >= r.y && hd.y0 < r.bottom());
            match hit {
                Some(i) => self.lift_card(hd.page, i, hd.x0, hd.y0),
                None => self.open_menu(hd.page, hd.x0, hd.y0),
            }
        }
    }

    /// A card is taken up: a copy follows the finger, its place stays as an empty glass pane, and the Remove bar shows.
    fn lift_card(&mut self, page: usize, idx: usize, fx: i32, fy: i32) {
        let rects = self.card_screen_rects(page);
        let (Some(r), Some(&id)) = (rects.get(idx).copied(), self.card_ids[page].get(idx)) else { return };
        let cd = CardDrag { page, id, oy: fy - r.y, ox: fx - r.x, x: r.x, w: r.w, h: r.h, remove: false };
        self.cdrag = Some(cd);
        self.dragy = fy;
        self.touch = Touch::Drag;
        let own = Rect::new(0, 0, r.w, r.h);
        let _ = self.win.set_rect(self.dragw, r.x, r.y, r.w as u32, r.h as u32);
        let _ = self.win.set_glass(self.dragw, 0, (0, 0, r.w, r.h), glass_card(0, own));
        let _ = self.win.draw(self.dragw, &card_list(&[id], &[own], None), false);
        let rr = remove_rect(self.size.0, self.bar_h);
        let _ = self.win.set_rect(self.barw, rr.x, rr.y, rr.w as u32, rr.h as u32);
        let _ = self.win.set_glass(self.barw, 0, (0, 0, rr.w, rr.h), th().glass(rr.h / 2));
        let _ = self.win.draw(self.barw, &remove_list(rr, false), false);
        if let Some(k) = self.cards.iter().position(|c| c.0 == page) {
            self.draw_card(k);
        }
    }

    /// Held at the left or right edge with something in the hand: the next page comes after a moment (see `step`).
    fn edge_update(&mut self, fx: i32) {
        let w = self.size.0;
        let dir = if fx < 80 { -1 } else if fx > w - 80 { 1 } else { 0 };
        match (dir, self.edge) {
            (0, _) => self.edge = None,
            (d, Some((e, _))) if e == d => {}
            (d, _) => self.edge = Some((d, ticks())),
        }
    }

    fn card_move(&mut self, fx: i32, fy: i32) {
        let Some(mut c) = self.cdrag else { return };
        // (held at the left or right edge for a moment, the next page comes)
        self.edge_update(fx);
        self.dragy = fy;
        let _ = self.win.set_rect(self.dragw, fx - c.ox, fy - c.oy, c.w as u32, c.h as u32);
        let rr = remove_rect(self.size.0, self.bar_h);
        let remove = fy < rr.bottom() + 40;
        if remove != c.remove {
            c.remove = remove;
            self.cdrag = Some(c);
            let _ = self.win.draw(self.barw, &remove_list(rr, remove), false);
        }
        // (where it would land if let go now: a faint pane on that row of the grid)
        let at_rest = self.scroll % self.size.0.max(1) == 0;
        let target = if remove || !at_rest {
            None
        } else {
            self.settle_card(self.page_now(), c.id, fy - c.oy - self.bar_h)
        };
        if target != self.ghost_y {
            self.ghost_y = target;
            match target {
                Some(y) => {
                    let _ = self.win.set_rect(self.ghost, c.x, y + self.bar_h, c.w as u32, c.h as u32);
                    let mut l = CommandList::new();
                    let _ = l.fill_round(Rect::new(0, 0, c.w, c.h), (c.h / 6).min(255), th().ink, 34);
                    let _ = self.win.draw(self.ghost, &l, false);
                }
                None => {
                    let _ = self.win.set_rect(self.ghost, 0, 0, 0, 0);
                }
            }
        }
    }

    fn card_drop(&mut self, cancel: bool) {
        let Some(c) = self.cdrag.take() else { return };
        self.ghost_y = None;
        let _ = self.win.set_rect(self.ghost, 0, 0, 0, 0);
        let _ = self.win.clear_glass(self.dragw, 0);
        let _ = self.win.set_rect(self.dragw, 0, 0, 0, 0);
        let _ = self.win.clear_glass(self.barw, 0);
        let _ = self.win.set_rect(self.barw, 0, 0, 0, 0);
        self.edge = None;
        let w = self.size.0.max(1);
        let dest = self.page_now();
        if c.remove && !cancel {
            self.card_ids[c.page].retain(|x| *x != c.id);
            self.scroll_to = dest as i32 * w;
            self.layout();
        } else {
            // (the card stays where it is dropped, on the nearest row of the grid that is free, on the page that is shown)
            let mut back = c.page;
            if !cancel {
                let want = self.dragy - c.oy - self.bar_h;
                let src = self.card_ids.iter().position(|v| v.contains(&c.id)).unwrap_or(c.page);
                if let Some(y) = self.settle_card(dest, c.id, want) {
                    self.card_y[c.id as usize % 4] = Some(y * 1000 / self.size.1.max(1));
                    if src != dest {
                        self.card_ids[src].retain(|x| *x != c.id);
                        self.card_ids[dest].push(c.id);
                    }
                    back = dest;
                } else {
                    back = src;
                }
            }
            self.scroll_to = back as i32 * w;
            self.layout();
        }
        if !cancel {
            self.save();
        }
    }

    fn drag_move(&mut self, fx: i32, fy: i32) {
        if self.cdrag.is_some() {
            self.card_move(fx, fy);
            return;
        }
        let Some(mut d) = self.drag else { return };
        d.fx = fx;
        d.fy = fy;
        let _ = self.win.set_rect(self.dragw, fx - d.size / 2, fy - d.size / 2, d.size as u32, d.size as u32);
        // (a folder opened for the icon: in it, the room for it follows the finger; out of it, the folder closes)
        if let (Hover::InFolder(f, hole), Pop::Folder(pf, r)) = (d.hover, self.pop) {
            if pf == f && r.inflate(24).contains(fx, fy) {
                let (w, h) = self.size;
                let cell = folder_cell(w, h);
                let n = self.folders.get(f).map_or(0, |fo| fo.apps.len());
                let at = folder_insert_at(r, n, cell, fx - r.x, fy - r.y);
                if at != hole {
                    d.hover = Hover::InFolder(f, at);
                    if let Some(fo) = self.folders.get(f) {
                        let _ = self.win.draw(self.menu, &folder_hole_list(r, fo, cell, at), false);
                    }
                }
                self.drag = Some(d);
                return;
            }
            self.close_pop();
            d.hover = Hover::None;
        }
        self.edge_update(fx);
        let rr = remove_rect(self.size.0, self.bar_h);
        let w = self.size.0.max(1);
        let old_cur = d.cur;
        if self.scroll % w == 0 {
            d.cur = self.page_now();
        }
        // (the dock is there whichever page is shown, also while the pages slide)
        let over = |q: usize, t: usize| if q == d.page && t == d.from { Hover::None } else { Hover::Slot(q, t) };
        let hover = if fy < rr.bottom() + 40 {
            Hover::Remove
        } else if let Some(t) = self.slot_hit(DOCK, fx, fy).filter(|_| th().dock()) {
            over(DOCK, t)
        } else if self.scroll % w != 0 {
            Hover::None
        } else {
            self.slot_hit(d.cur, fx, fy).map_or(Hover::None, |t| over(d.cur, t))
        };
        // (over a folder that has room for the app: it opens after a moment)
        let for_folder = match (hover, d.item) {
            (Hover::Slot(q, t), Item::App(a)) => match self.slots[q][t] {
                Some(Item::Folder(f)) => self.folders.get(f as usize).is_some_and(|fo| fo.apps.len() < FOLDER_MAX && !fo.apps.contains(&a)),
                _ => false,
            },
            _ => false,
        };
        match hover {
            Hover::Slot(q, t) if for_folder => {
                if !self.fdwell.is_some_and(|(q0, t0, _)| (q0, t0) == (q, t)) {
                    self.fdwell = Some((q, t, ticks()));
                }
            }
            _ => self.fdwell = None,
        }
        if hover != d.hover || d.cur != old_cur {
            let was_remove = d.hover == Hover::Remove;
            let mut redraw: Vec<usize> = Vec::from([d.page, d.cur, old_cur]);
            for h in [d.hover, hover] {
                if let Hover::Slot(q, _) = h {
                    redraw.push(q);
                }
            }
            redraw.sort_unstable();
            redraw.dedup();
            d.hover = hover;
            self.drag = Some(d);
            for q in redraw {
                self.draw_page(q);
            }
            if was_remove || hover == Hover::Remove {
                let _ = self.win.draw(self.barw, &remove_list(rr, hover == Hover::Remove), false);
            }
        } else {
            self.drag = Some(d);
        }
    }

    /// The finger lifted with an icon in it: it is dropped where it is (on a free place it moves there, on an icon it makes a folder or goes into one, on the bar it is taken away).
    fn drag_drop(&mut self, cancel: bool) {
        if self.cdrag.is_some() {
            self.card_drop(cancel);
            return;
        }
        let Some(d) = self.drag.take() else { return };
        self.fdwell = None;
        let _ = self.win.set_rect(self.dragw, 0, 0, 0, 0);
        let _ = self.win.clear_glass(self.barw, 0);
        let _ = self.win.set_rect(self.barw, 0, 0, 0, 0);
        self.edge = None;
        let src = d.page;
        let dest = if let Hover::Slot(q, _) = d.hover { q } else { d.cur };
        let mut stay = src;
        // (whether it left the place it was taken from)
        let mut left = false;
        if !cancel {
            match d.hover {
                Hover::Remove => left = true,
                Hover::Slot(_, t) => {
                    stay = dest;
                    match (self.slots[dest][t], d.item) {
                        (None, _) => {
                            self.slots[dest][t] = Some(d.item);
                            left = true;
                        }
                        (Some(Item::App(a)), Item::App(b)) if self.folders.len() < 250 => {
                            self.folder_seq += 1;
                            let name = if self.folder_seq == 1 { String::from("Folder") } else { format!("Folder {}", self.folder_seq) };
                            self.folders.push(Folder { name, apps: Vec::from([a, b]) });
                            self.slots[dest][t] = Some(Item::Folder(self.folders.len() as u8 - 1));
                            left = true;
                        }
                        (Some(Item::Folder(f)), Item::App(b)) => {
                            if let Some(fo) = self.folders.get_mut(f as usize) {
                                if fo.apps.len() < FOLDER_MAX && !fo.apps.contains(&b) {
                                    fo.apps.push(b);
                                    left = true;
                                }
                            }
                        }
                        // (two places change their icons: not for one out of a folder, which has no place to give)
                        (Some(other), _) if d.folder.is_none() && !d.drawer => {
                            self.slots[dest][t] = Some(d.item);
                            self.slots[src][d.from] = Some(other);
                        }
                        _ => {}
                    }
                }
                Hover::InFolder(f, at) => {
                    stay = d.cur;
                    if let (Some(fo), Item::App(b)) = (self.folders.get_mut(f), d.item) {
                        if fo.apps.len() < FOLDER_MAX && !fo.apps.contains(&b) {
                            fo.apps.insert(at.min(fo.apps.len()), b);
                            left = true;
                        }
                    }
                    // (the folder stays open, the app in it where it was put)
                    if let (Pop::Folder(pf, r), Some(fo)) = (self.pop, self.folders.get(f)) {
                        if pf == f {
                            let _ = self.win.draw(self.menu, &folder_list(r, fo, folder_cell(self.size.0, self.size.1)), false);
                        }
                    }
                    self.draw_folder_icons(f);
                }
                Hover::None => {}
            }
        } else if matches!(d.hover, Hover::InFolder(..)) {
            self.close_pop();
        }
        match d.folder {
            None if d.drawer => println!("[home] the app from the drawer {}", if left && d.hover != Hover::Remove { "put down" } else { "not put anywhere" }),
            None if left => self.slots[src][d.from] = None,
            None => {}
            Some((f, i)) => {
                // (not put anywhere: back into its folder, at its place)
                if let (false, Some(fo), Item::App(a)) = (left, self.folders.get_mut(f), d.item) {
                    let i = i.min(fo.apps.len());
                    fo.apps.insert(i, a);
                }
                self.draw_folder_icons(f);
                println!("[home] the app out of folder {} {}", f, if left { "put down" } else { "went back" });
            }
        }
        if !cancel {
            self.save();
        }
        // (the page it was dropped on stays in view; with no place it was dropped on, the page it came from; the dock is on every page: the page shown stays)
        let w = self.size.0;
        let show = if cancel || d.hover == Hover::None || d.hover == Hover::Remove { src } else { stay };
        self.scroll_to = self.page_for(show) as i32 * w;
        self.draw_page(src);
        if dest != src {
            self.draw_page(dest);
        }
        if d.cur != src && d.cur != dest {
            self.draw_page(d.cur);
        }
    }

    // ---- the layout is kept in /data/home-layout (when the volume is there)

    fn save(&self) {
        let mut t = String::new();
        // (`v 2`: the dock's places are written `s d`; before it the dock was the number after the last page there could be, 5, or 3 in a file with no `g` line)
        // (`v 3`: apps are named by their program's id, `a:ID`; the numbers before it were the placeholder apps of the first home screens, and are dropped)
        t.push_str("v 3\n");
        t.push_str(&format!("g {}\n", self.page_grid[..self.npages].iter().map(|g| if *g { "1" } else { "0" }).collect::<Vec<_>>().join("")));
        for p in (0..self.npages).chain([DOCK]) {
            for i in 0..places(p) {
                match self.slots[p][i] {
                    Some(Item::App(a)) => t.push_str(&format!("s {} {i} a:{}\n", page_name(p), app_id(a))),
                    Some(Item::Folder(f)) => t.push_str(&format!("s {} {i} f{f}\n", page_name(p))),
                    None => {}
                }
            }
        }
        for (i, f) in self.folders.iter().enumerate() {
            let apps: Vec<&str> = f.apps.iter().map(|&a| app_id(a)).collect();
            t.push_str(&format!("f {i} {}|{}\n", f.name, apps.join(",")));
        }
        for (p, ids) in self.card_ids.iter().enumerate().take(self.npages) {
            let ids: Vec<String> = ids.iter().map(|&c| match self.card_y[c as usize % 4] {
                Some(y) => format!("{c}:{y}"),
                None => format!("{c}"),
            }).collect();
            t.push_str(&format!("c {p} {}\n", ids.join(",")));
        }
        t.push_str(&format!("n {}\n", self.folder_seq));
        for k in &self.known {
            t.push_str(&format!("k {k}\n"));
        }
        if fs::write(LAYOUT_PATH, t.as_bytes()).is_err() {
            println!("[home] layout not saved");
        }
    }

    fn load(&mut self) {
        let Ok(t) = fs::read_to_string(LAYOUT_PATH) else { return };
        let mut slots: Slots = [[None; SLOTS]; MAX_PAGES + 1];
        // (a layout from before pages could be added has no `g` line: the first three)
        let (mut npages, mut grids) = (FIRST_PAGES, default_grids());
        let mut g_seen = false;
        let mut v2 = false;
        let mut v3 = false;
        let mut dock_seen = false;
        let mut folders: Vec<Folder> = Vec::new();
        let mut seq = 0;
        let mut cards = default_cards();
        let mut ys: [Option<i32>; 4] = [None; 4];
        let mut ys_seen = [false; 4];
        let mut known: Vec<&'static str> = Vec::new();
        for line in t.lines() {
            let mut it = line.split(' ');
            match it.next() {
                Some("s") => {
                    let (Some(mut p), Some(i), Some(v)) = (it.next().and_then(|x| if x == "d" { Some(DOCK) } else { x.parse::<usize>().ok() }), it.next().and_then(|x| x.parse::<usize>().ok()), it.next()) else { continue };
                    // (a layout from before pages could be added, which has no `g` line (it comes first), had three pages and the dock after them; one from before `v 2`, five pages at most and the dock after them)
                    if !g_seen && p == FIRST_PAGES {
                        p = DOCK;
                    } else if g_seen && !v2 && p == 5 {
                        p = DOCK;
                    }
                    if p > DOCK || i >= places(p) {
                        continue;
                    }
                    dock_seen |= p == DOCK;
                    slots[p][i] = match (v.strip_prefix("a:"), v.strip_prefix('f').and_then(|x| x.parse::<u8>().ok())) {
                        (Some(id), _) if !id.is_empty() => intern(id).map(Item::App),
                        (_, Some(n)) => Some(Item::Folder(n)),
                        // (`a` and a number: a placeholder app of the first home screens)
                        _ => None,
                    };
                }
                Some("f") => {
                    let rest: Vec<&str> = it.collect();
                    let rest = rest.join(" ");
                    let Some((idx, tail)) = rest.split_once(' ') else { continue };
                    let Some((name, apps)) = tail.split_once('|') else { continue };
                    if idx.parse::<usize>().ok() != Some(folders.len()) {
                        continue;
                    }
                    // (ids; numbers were placeholder apps)
                    let apps = apps.split(',').filter(|a| !a.is_empty() && a.parse::<u8>().is_err()).filter_map(intern).take(FOLDER_MAX).collect();
                    folders.push(Folder { name: String::from(name), apps });
                }
                Some("c") => {
                    let Some(p) = it.next().and_then(|x| x.parse::<usize>().ok()).filter(|p| *p < MAX_PAGES) else { continue };
                    let mut ids: Vec<u8> = Vec::new();
                    for e in it.next().unwrap_or("").split(',') {
                        let (c, y) = match e.split_once(':') {
                            Some((c, y)) => (c.parse::<u8>().ok(), y.parse::<i32>().ok().filter(|y| (0..1000).contains(y))),
                            None => (e.parse::<u8>().ok(), None),
                        };
                        let Some(c) = c else { continue };
                        if c <= 3 && !ys_seen[c as usize] {
                            ys_seen[c as usize] = true;
                            ids.push(c);
                            ys[c as usize] = y;
                        }
                    }
                    cards[p] = ids;
                }
                Some("n") => seq = it.next().and_then(|x| x.parse().ok()).unwrap_or(0),
                Some("k") => {
                    if let Some(a) = it.next().filter(|x| !x.is_empty()).and_then(intern) {
                        known.push(app_id(a));
                    }
                }
                Some("v") => {
                    let v = it.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
                    v2 = v >= 2;
                    v3 = v >= 3;
                }
                Some("g") => {
                    let g = it.next().unwrap_or("").as_bytes();
                    g_seen = true;
                    if (1..=MAX_PAGES).contains(&g.len()) && g.iter().all(|b| *b == b'0' || *b == b'1') {
                        npages = g.len();
                        for (i, b) in g.iter().enumerate() {
                            grids[i] = *b == b'1';
                        }
                    }
                }
                _ => {}
            }
        }
        let _ = dock_seen;
        // (a folder of a layout from before `v 3` that had only placeholder apps is empty now: it goes, and the folders after it move up)
        if !v3 {
            let mut keep: Vec<Option<u8>> = Vec::new();
            let mut kept: Vec<Folder> = Vec::new();
            for f in folders {
                if f.apps.is_empty() {
                    keep.push(None);
                } else {
                    keep.push(Some(kept.len() as u8));
                    kept.push(f);
                }
            }
            folders = kept;
            for c in slots.iter_mut().flatten() {
                if let Some(Item::Folder(n)) = *c {
                    *c = keep.get(n as usize).copied().flatten().map(Item::Folder);
                }
            }
        }
        // (cards saved before are the demo cards, which are gone: none is kept, and a page that was only for them gets an icon grid)
        if cards.iter().any(|c| !c.is_empty()) {
            println!("[home] the demo cards are gone: the saved ones are left out");
        }
        cards = default_cards();
        ys = [None; 4];
        grids = default_grids();
        // (nothing is on a page that is not there)
        for p in npages..MAX_PAGES {
            slots[p] = [None; SLOTS];
            cards[p].clear();
        }
        // (a place that names a folder that is not there is empty)
        for p in 0..=DOCK {
            for i in 0..SLOTS {
                if let Some(Item::Folder(f)) = slots[p][i] {
                    if f as usize >= folders.len() {
                        slots[p][i] = None;
                    }
                }
            }
        }
        self.slots = slots;
        self.folders = folders;
        self.card_ids = cards;
        self.card_y = ys;
        self.folder_seq = seq;
        self.known = known;
        self.npages = npages;
        self.page_grid = grids;
        let icons: Vec<usize> = (0..=DOCK).filter(|&p| p < npages || p == DOCK).map(|p| self.slots[p].iter().filter(|c| c.is_some()).count()).collect();
        let cards: Vec<usize> = self.card_ids.iter().take(npages).map(|c| c.len()).collect();
        println!("[home] layout loaded: {npages} pages, icons on each and the dock {icons:?}, cards on each {cards:?}");
    }

    fn draw_card(&mut self, k: usize) {
        let (p, win, _) = self.cards[k];
        let Some((_, panes)) = card_group(&self.card_rects(p)) else { return };
        let _ = self.win.draw(win, &card_list(&self.card_ids[p], &panes, self.cdrag.map(|c| c.id)), false);
    }

    fn draw_all(&mut self) {
        let (w, h) = self.size;
        let _ = self.win.draw(self.wall, &wallpaper(w, h), false);
        for p in 0..self.npages {
            self.draw_page(p);
        }
        for k in 0..self.cards.len() {
            self.draw_card(k);
        }
        self.draw_dock();
        let c = drawer_card(w, h, self.bar_h);
        let _ = self.win.draw(self.drawer, &drawer_list(c.w, c.h, 1000), false);
    }

    /// One animation step: the pages and the drawer ease towards where they are going.
    fn step(&mut self) -> bool {
        let mut moving = false;
        if let (Some((x, y, t0)), Pop::Folder(f, r)) = (self.fhold, self.pop) {
            if ticks().saturating_sub(t0) >= HOLD_TICKS {
                self.fhold = None;
                self.folder_lift(f, r, x, y);
            }
        }
        if let Some((q, t, t0)) = self.fdwell {
            if ticks().saturating_sub(t0) >= FOLDER_DWELL_TICKS {
                self.fdwell = None;
                self.open_folder_for_drop(q, t);
            }
        }
        if let Some((x, y, t0)) = self.dhold {
            if ticks().saturating_sub(t0) >= HOLD_TICKS {
                self.dhold = None;
                self.drawer_lift(x, y);
            }
        }
        // (the overview opening or closing: eased, quick at first)
        if let Some(a) = self.pan.filter(|a| a.phase != PanPhase::Open && self.pop_fade.is_none()) {
            let k = (ticks().saturating_sub(a.t0) * 1000 / a.ticks()).min(1000) as i64;
            let u = 1000 - k;
            let e = (1000 - u * u * u / 1_000_000) as i32;
            let opening = a.phase == PanPhase::Opening;
            if k >= 1000 {
                if opening {
                    self.place_pan(1000);
                    self.pan = Some(PopAnim { phase: PanPhase::Open, ..a });
                } else {
                    self.hide_menu();
                }
            } else {
                self.place_pan(if opening { e } else { 1000 - e });
            }
            moving = true;
        }
        if let Some((t0, from)) = self.ov_snap {
            let k = (ticks().saturating_sub(t0) * 1000 / OV_SNAP_TICKS).min(1000) as i64;
            let u = 1000 - k;
            let e = 1000 - u * u * u / 1_000_000;
            self.ov_off = (from as i64 * (1000 - e) / 1000) as i32;
            if k >= 1000 {
                self.ov_snap = None;
                self.ov_off = 0;
            }
            self.place_overview(1000);
            moving = true;
        }
        if let Some((t0, opening)) = self.ov_anim {
            let k = (ticks().saturating_sub(t0) * 1000 / OV_TICKS).min(1000) as i64;
            let u = 1000 - k;
            let e = (1000 - u * u * u / 1_000_000) as i32;
            if k >= 1000 {
                self.ov_anim = None;
                if opening {
                    self.place_overview(1000);
                } else {
                    self.finish_close();
                }
            } else {
                self.place_overview(if opening { e } else { 1000 - e });
            }
            moving = true;
        }
        if let Some(hd) = self.hold {
            if matches!(self.touch, Touch::Page { sideways: None, .. }) && ticks().saturating_sub(hd.t0) >= HOLD_TICKS {
                self.hold = None;
                self.pending = None;
                self.long_press(hd);
            }
        }
        if let Some((p, i, t)) = self.pending {
            // (shown pressed once the finger has stayed: a swipe starts before that)
            if ticks().saturating_sub(t) >= 6 && matches!(self.touch, Touch::Page { sideways: None, .. }) {
                self.pending = None;
                self.pressed = Some((p, i));
                self.draw_page(p);
            }
        }
        if let (Some(a), Some((d, t0)), None) = (self.drag, self.edge, self.cdrag) {
            let w = self.size.0.max(1);
            if self.scroll == self.scroll_to && ticks().saturating_sub(t0) >= 40 {
                let np = (self.page_now() as i32 + d).clamp(0, self.npages as i32 - 1);
                self.scroll_to = np * w;
                self.edge = Some((d, ticks()));
            }
            if self.scroll % w == 0 && self.page_now() != a.cur {
                self.drag_move(a.fx, a.fy);
            }
        }
        if let (Some(c), Some((d, t0))) = (self.cdrag, self.edge) {
            let w = self.size.0.max(1);
            if self.scroll == self.scroll_to && ticks().saturating_sub(t0) >= 40 {
                let np = (self.page_now() as i32 + d).clamp(0, self.npages as i32 - 1);
                self.scroll_to = np * w;
                self.edge = Some((d, ticks()));
            }
            if self.scroll % w == 0 && self.page_now() != c.page {
                // (the card is over another page now)
                self.cdrag = Some(CardDrag { page: self.page_now(), ..c });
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
        if let Some((t0, from)) = self.dr_close {
            if self.open_to != 0 || matches!(self.touch, Touch::Drawer { .. }) {
                self.dr_close = None;
            } else {
                // (slides down: smooth at both ends)
                let k = (ticks().saturating_sub(t0) * 1000 / DRAWER_CLOSE_TICKS).min(1000) as i32;
                let e = k * k * (3000 - 2 * k) / 1_000_000;
                self.open = from - from * e / 1000;
                if k >= 1000 {
                    self.open = 0;
                    self.dr_close = None;
                }
                self.place_drawer();
                moving = true;
            }
        }
        if self.dr_close.is_none() && !matches!(self.touch, Touch::Drawer { .. }) && self.open != self.open_to {
            let d = self.open_to - self.open;
            self.open += if d.abs() <= 24 { d } else { d / 2 };
            self.place_drawer();
            moving = true;
        }
        moving || self.touch != Touch::None
    }

    /// One finger at a time: a second finger that comes down while one is on the screen is only watched (it would take the first one's icon out of its hand, or its swipe), for a
    /// pinch (`check_pinch`). If the first one lifts while the second is still down (a quick swipe that came down just before the last one lifted), the second is the finger from then on.
    fn event(&mut self, e: Event) {
        let Event::Pointer { window, id, phase, x, y } = e else {
            self.event_one(e);
            return;
        };
        let at = self.to_screen(window, x, y);
        if let Some(mut s) = self.second.filter(|s| s.id == id) {
            match phase {
                Phase::Move => {
                    if let Some(a) = at {
                        s.at = a;
                    }
                    s.raw = (window, x, y);
                    self.second = Some(s);
                    self.check_pinch();
                }
                Phase::Up | Phase::Cancel => {
                    if !self.pinched {
                        let a = self.fpos.unwrap_or(s.at);
                        println!("[home] two fingers, no pinch: {} px apart at first, {} px at the end", isqrt(s.d0), isqrt(dist2(a, s.at)));
                    }
                    self.second = None;
                    if self.finger.is_none() {
                        self.pinched = false;
                    }
                }
                _ => {}
            }
            return;
        }
        let mut ends = false;
        match phase {
            Phase::Down => {
                if self.finger.is_some_and(|f| f != id) {
                    // (one finger reported twice, at the same place, is not a second finger)
                    let copy = matches!((self.fpos, at), (Some(a), Some(b)) if dist2(a, b) < 30 * 30);
                    if let (None, Some(a), Some(b), false) = (self.second, self.fpos, at, copy) {
                        self.second = Some(Second { id, at: b, raw: (window, x, y), d0: dist2(a, b) });
                        // (two fingers: the first one does not start anything new now, no long press, no drawer, no swipe; what it was doing already goes on)
                        self.hold = None;
                        self.pending = None;
                    }
                    return;
                }
                // (a new touch: nothing of an earlier pinch is left, even if an end of it was lost)
                self.second = None;
                self.pinched = false;
                self.finger = Some(id);
                self.fpos = at;
            }
            Phase::Hover => {}
            _ => {
                if self.finger != Some(id) {
                    return;
                }
                if at.is_some() {
                    self.fpos = at;
                }
                ends = matches!(phase, Phase::Up | Phase::Cancel);
            }
        }
        if !self.pinched {
            self.event_one(e);
        }
        if phase == Phase::Move {
            self.check_pinch();
        }
        if ends {
            self.finger = None;
            if self.pinched {
                if self.second.is_none() {
                    self.pinched = false;
                }
            } else if let Some(s) = self.second.take() {
                self.finger = Some(s.id);
                self.fpos = Some(s.at);
                self.event_one(Event::Pointer { window: s.raw.0, id: s.id, phase: Phase::Down, x: s.raw.1, y: s.raw.2 });
            }
        }
    }

    fn event_one(&mut self, e: Event) {
        let (w, h) = self.size;
        // (back or home from the navigation bar while the home screen is up: what is open over it closes, the drawer first)
        if let Event::Close { .. } = e {
            if self.open > 0 || self.open_to > 0 {
                self.dr_close = Some((ticks(), self.open));
                self.open_to = 0;
            } else if self.pop != Pop::None {
                self.close_pop();
            }
            return;
        }
        // (in the overview the pages are scaled pictures that get no touches: a touch lands on the wallpaper, or on the buttons' band)
        if let (Pop::Overview(sel), Event::Pointer { window, phase, x, y, .. }) = (self.pop, e) {
            if let Some((sx, sy)) = self.to_screen(window, x, y) {
                self.overview_touch(phase, sx, sy, sel);
            }
            return;
        }
        if let Event::Pointer { window, phase, .. } = e {
            // (a finger that closes the menu or a folder does nothing else; its rest is not a touch of the screen)
            if self.swallow {
                if matches!(phase, Phase::Up | Phase::Cancel) {
                    self.swallow = false;
                }
                return;
            }
            // (a touch outside the drawer card, while the drawer is up, closes it)
            if phase == Phase::Down && self.open > 8 && window != self.drawer.0 && !(window == self.menu.0 && self.pop != Pop::None) {
                self.open_to = 0;
                self.swallow = true;
                return;
            }
            // (a folder that is opening or closing takes no touch: the finger's rest is not heard)
            if phase == Phase::Down && self.pan_moving() {
                self.swallow = true;
                return;
            }
            if phase == Phase::Down && self.pop != Pop::None && window != self.menu.0 {
                self.close_pop();
                self.swallow = true;
                return;
            }
        }
        match e {
            // (recents came up from the handle at the bottom: the home screen is in recents' home card (bit 2), and what was open over it (the overview, the
            // drawer, a menu or a folder) fades out as the card comes with the finger; hidden altogether, it goes at once)
            Event::Configure { window, state, .. } if window == self.drawer.0 && (state & 4 != 0 || state & 1 == 0 || self.ov_fade.is_some() || self.dr_fade.is_some() || self.pop_fade.is_some()) => {
                let (card, hidden) = (card_progress(state), state & 1 == 0);
                if matches!(self.pop, Pop::Overview(_)) {
                    self.overview_in_card(card, hidden);
                }
                if self.open > 0 || self.dr_fade.is_some() {
                    self.drawer_in_card(card, hidden);
                }
                if self.pan.is_some() || self.pop_fade.is_some() {
                    self.pop_in_card(card, hidden);
                }
            }
            Event::Configure { window, w: cw, h: ch, .. } if window == self.wall.0 => {
                if (cw as i32, ch as i32) != self.size && cw > 0 {
                    self.drag_drop(true);
                    self.close_pop();
                    self.size = (cw as i32, ch as i32);
                    self.layout();
                }
                // (a new look comes with a CONFIGURE: the panes' glass is set again and everything drawn again in it)
                if let Ok(t) = self.win.theme() {
                    if Some(t) != *THEME.lock() {
                        println!("[home] a new look");
                        *THEME.lock() = Some(t);
                        self.close_pop();
                        self.layout();
                        self.draw_all();
                    }
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.wall.0 || window == self.dock.0 || self.pages.iter().any(|p| p.0 == window) || self.cards.iter().any(|c| c.1 .0 == window) => {
                // (the finger's place on the screen: a page's coordinates are where the page is, a card's start at its home place, the wallpaper's are the screen's)
                let mut y = y;
                let (p, sx, sy, on_card) = if window == self.wall.0 {
                    (self.page_now(), x, y, true)
                } else if window == self.dock.0 {
                    // (the dock's coordinates start at its window's top)
                    (DOCK, x, y + self.dock_rect().1, false)
                } else {
                    match self.pages.iter().position(|q| q.0 == window) {
                        Some(p) => {
                            // (a page's window is a strip at its home place, the screen's left edge: its coordinates are put back to the page area's)
                            y += page_band(w, h).0;
                            (p, x, y + self.bar_h, false)
                        }
                        None => {
                            let c = self.cards.iter().find(|c| c.1 .0 == window).copied().unwrap_or((0, self.wall, Rect::default()));
                            (c.0, x + c.2.x, y + c.2.y, true)
                        }
                    }
                };
                match phase {
                    Phase::Down => {
                        // (an icon still in the hand from a finger whose end was lost goes back)
                        self.drag_drop(true);
                        self.scroll_to = self.scroll;
                        self.touch = Touch::Page { x0: sx, y0: sy, scroll0: self.scroll, sideways: None, p };
                        self.pending = None;
                        self.hold = Some(Hold { x0: sx, y0: sy, t0: ticks(), page: p, slot: None });
                        if !on_card {
                            if let Some(i) = self.slot_hit(p, sx, sy) {
                                if let Some(hd) = self.hold.as_mut() {
                                    hd.slot = Some(i);
                                }
                                if self.slots[p][i].is_some() {
                                    self.pending = Some((p, i, ticks()));
                                }
                            }
                        }
                    }
                    Phase::Move if self.touch == Touch::Drag => self.drag_move(sx, sy),
                    Phase::Move if matches!(self.touch, Touch::Drawer { .. }) => {
                        if let Touch::Drawer { y0, open0, .. } = self.touch {
                            self.open = (open0 + y0 - sy).clamp(0, self.open_max());
                            self.place_drawer();
                        }
                    }
                    Phase::Up | Phase::Cancel if matches!(self.touch, Touch::Drawer { .. }) => self.settle_drawer(),
                    Phase::Move => {
                        if let Touch::Page { x0, y0, scroll0, sideways, p: tp } = self.touch {
                            if sideways.is_none() && self.second.is_some() {
                                return;
                            }
                            let (dx, dy) = (sx - x0, sy - y0);
                            if dx.abs() > SLOP || dy.abs() > SLOP {
                                self.hold = None;
                            }
                            let mut side = sideways;
                            if side.is_none() && dx.abs() > SLOP && dx.abs() > dy.abs() {
                                side = Some(true);
                                self.pending = None;
                                if let Some((pp, _)) = self.pressed.take() {
                                    self.draw_page(pp);
                                }
                            } else if side.is_none() && dy.abs() > SLOP {
                                side = Some(false);
                                self.pending = None;
                                // (a swipe up that starts in the lower half of the screen pulls the app drawer up)
                                if dy < 0 && y0 > h / 2 && self.drag.is_none() && self.cdrag.is_none() {
                                    if let Some((pp, _)) = self.pressed.take() {
                                        self.draw_page(pp);
                                    }
                                    self.hold = None;
                                    self.touch = Touch::Drawer { y0, open0: self.open, moved: true };
                                    self.open_to = self.open;
                                    self.open = (self.open + y0 - sy).clamp(0, self.open_max());
                                    self.place_drawer();
                                    return;
                                }
                            }
                            self.touch = Touch::Page { x0, y0, scroll0, sideways: side, p: tp };
                            if side == Some(true) {
                                self.scroll = (scroll0 - dx).clamp(0, (self.npages as i32 - 1) * w);
                                self.place_pages();
                            }
                        }
                    }
                    Phase::Up | Phase::Cancel if self.touch == Touch::Drag => {
                        if phase == Phase::Up {
                            // (dropped where the finger lifted, even if the last move was lost)
                            self.drag_move(sx, sy);
                        }
                        self.drag_drop(phase == Phase::Cancel);
                        self.touch = Touch::None;
                    }
                    Phase::Up | Phase::Cancel => {
                        // (a tap, no swipe and not held: a folder opens, an app starts)
                        if let (Some(hd), Phase::Up) = (self.hold.take(), phase) {
                            if let Some(i) = hd.slot {
                                match self.slots[hd.page][i] {
                                    Some(Item::Folder(f)) => self.open_folder(f as usize, hd.page, i),
                                    Some(Item::App(a)) => self.launch(a),
                                    None => {}
                                }
                            }
                        }
                        if let Touch::Page { x0, scroll0, sideways, .. } = self.touch {
                            if sideways == Some(true) {
                                // it settles on the page the finger was taking it to: a fifth of the width is enough
                                let dx = sx - x0;
                                let base = (scroll0 + w / 2) / w;
                                let idx = if dx < -w / 5 { base + 1 } else if dx > w / 5 { base - 1 } else { base };
                                self.scroll_to = idx.clamp(0, self.npages as i32 - 1) * w;
                            } else {
                                // (a touch that came while the pages were still settling and lifted without a swipe: the pages go on to the nearest page, not stay where they were caught)
                                self.scroll_to = ((self.scroll + w / 2) / w).clamp(0, self.npages as i32 - 1) * w;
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
            Event::Pointer { window, phase, x, y, .. } if window == self.menu.0 && self.touch == Touch::Drag => {
                // (an app taken out of a folder: the finger stays with the menu's window, which is going back into the folder's icon or gone by now)
                let (sx, sy) = (x + self.menu_at.0, y + self.menu_at.1);
                match phase {
                    Phase::Move => self.drag_move(sx, sy),
                    Phase::Up | Phase::Cancel => {
                        if phase == Phase::Up {
                            self.drag_move(sx, sy);
                        }
                        self.drag_drop(phase == Phase::Cancel);
                        self.touch = Touch::None;
                    }
                    _ => {}
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.menu.0 && matches!(self.pop, Pop::Folder(..)) => match phase {
                Phase::Down => self.fhold = Some((x, y, ticks())),
                Phase::Move => {
                    if self.fhold.is_some_and(|(x0, y0, _)| (x - x0).abs() > SLOP || (y - y0).abs() > SLOP) {
                        self.fhold = None;
                    }
                }
                Phase::Up => {
                    // (a tap on an app of the open folder starts it; the folder closes behind it)
                    if let (Some((x0, y0, _)), Pop::Folder(f, r)) = (self.fhold.take(), self.pop) {
                        let n = self.folders.get(f).map_or(0, |fo| fo.apps.len());
                        if let Some(i) = folder_app_at(r, n, folder_cell(self.size.0, self.size.1), x0, y0) {
                            let a = self.folders[f].apps[i];
                            self.close_pop();
                            self.launch(a);
                        }
                    }
                }
                _ => self.fhold = None,
            },
            Event::Pointer { window, phase, y, .. } if window == self.menu.0 => {
                if let (Phase::Up, Pop::Menu(page, r)) = (phase, self.pop) {
                    let i = (y - 12).div_euclid(MENU_ITEM_H);
                    if (0..MENU_ITEMS.len() as i32).contains(&i) && self.menu_enabled(page)[i as usize] {
                        self.menu_action(page, i as usize);
                    } else if y < 0 || y > r.h {
                        self.close_pop();
                    }
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.drawer.0 && self.touch == Touch::Drag => {
                // (an app taken from the drawer: the finger stays with the drawer's window, whose coordinates are its card's resting place while it goes down)
                let (w, h) = self.size;
                let c = drawer_card(w, h, self.bar_h);
                let (sx, sy) = (x + c.x, y + c.y);
                match phase {
                    Phase::Move => self.drag_move(sx, sy),
                    Phase::Up | Phase::Cancel => {
                        if phase == Phase::Up {
                            self.drag_move(sx, sy);
                        }
                        self.drag_drop(phase == Phase::Cancel);
                        self.touch = Touch::None;
                    }
                    _ => {}
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.drawer.0 => match phase {
                Phase::Down => {
                    self.touch = Touch::Drawer { y0: y + 0, open0: self.open, moved: false };
                    self.open_to = self.open;
                    // (the drawer all the way up: its coordinates are the card's own, and a finger that stays is a long press)
                    self.dhold = (self.open == self.open_max()).then(|| (x, y, ticks()));
                }
                Phase::Move => {
                    if self.dhold.is_some_and(|(x0, y0, _)| (x - x0).abs() > SLOP || (y - y0).abs() > SLOP) {
                        self.dhold = None;
                    }
                    // (the drawer's own coordinates are the card's when it is all the way up, and it moves: the finger's place on the screen is what counts)
                    if let Touch::Drawer { y0, open0, .. } = self.touch {
                        let dy = y0 - y;
                        self.open = (open0 + dy).clamp(0, self.open_max());
                        self.place_drawer();
                        self.touch = Touch::Drawer { y0, open0, moved: true };
                    }
                }
                Phase::Up | Phase::Cancel => {
                    // (a tap on an app of the open drawer starts it; the drawer goes down behind it)
                    let tap = self.dhold.take().filter(|_| phase == Phase::Up);
                    self.settle_drawer();
                    if let Some(a) = tap.and_then(|(x0, y0, _)| {
                        let (w, h) = self.size;
                        let c = drawer_card(w, h, self.bar_h);
                        drawer_app_at(c.w, c.h, x0, y0)
                    }) {
                        self.open_to = 0;
                        self.launch(a);
                    }
                }
                Phase::Hover => {}
            },
            _ => {}
        }
        let _ = w;
    }

    // ---- the pinch and the overview of the pages

    /// A finger's place on the screen, from the place in the window it went down on (`None` for a window that is not part of the home screen).
    fn to_screen(&self, window: u8, x: i32, y: i32) -> Option<(i32, i32)> {
        let (w, h) = self.size;
        if window == self.wall.0 {
            Some((x, y))
        } else if window == self.menu.0 && matches!(self.pop, Pop::Overview(_)) {
            Some((x, y + overview_rects(self.npages, 0, 0, w, h, self.bar_h).1.y))
        } else if window == self.dock.0 {
            Some((x, y + self.dock_rect().1))
        } else if self.pages.iter().any(|p| p.0 == window) {
            Some((x, y + page_band(w, h).0 + self.bar_h))
        } else {
            self.cards.iter().find(|c| c.1 .0 == window).map(|c| (x + c.2.x, y + c.2.y))
        }
    }

    /// Two fingers make a pinch when nothing else has them: no drawer, no menu or folder, nothing in the hand.
    fn can_pinch(&self) -> bool {
        self.open == 0 && self.open_to == 0 && !self.swallow && self.drag.is_none() && self.cdrag.is_none() && matches!(self.pop, Pop::None | Pop::Overview(_)) && !matches!(self.touch, Touch::Drawer { .. })
    }

    /// Two fingers that came down at least a fifth of the screen's width apart and have come closer (to seven tenths of that) show every page; in the overview, two that move apart
    /// (to 1.4 times, and at least a third of the width) close it. What the first finger was doing (a swipe, a press) stops, and the pages go to the nearest one.
    fn check_pinch(&mut self) {
        let (Some(s), Some(a), Some(_), false) = (self.second, self.fpos, self.finger, self.pinched) else { return };
        if !self.can_pinch() || self.ov_anim.is_some() {
            return;
        }
        let w = self.size.0 as i64;
        let d = dist2(a, s.at);
        let overview = matches!(self.pop, Pop::Overview(_));
        let go = if overview { d * 100 > s.d0 * 196 && d > w * w / 9 } else { s.d0 >= w * w / 25 && d * 100 < s.d0 * 49 };
        if !go {
            return;
        }
        self.pinched = true;
        self.hold = None;
        self.pending = None;
        if let Some((pp, _)) = self.pressed.take() {
            self.draw_page(pp);
        }
        self.touch = Touch::None;
        self.ov_down = None;
        let wi = self.size.0.max(1);
        self.scroll_to = ((self.scroll + wi / 2) / wi).clamp(0, self.npages as i32 - 1) * wi;
        println!("[home] pinch: {} px apart at first, {} px now", isqrt(s.d0), isqrt(d));
        if overview {
            self.close_overview();
        } else {
            self.open_overview();
        }
    }

    /// Every page at once: the pages' own windows (their icons and cards), made smaller by the compositor, each over a glass pane, with the buttons under them. It opens from the
    /// page shown, which shrinks into its place while the others come in from the sides (see `step`); nothing is drawn again for that.
    fn open_overview(&mut self) {
        let w = self.size.0;
        let sel = self.page_now();
        self.close_pop();
        // (the overview's buttons are the menu's window: a menu still going back is put away)
        self.hide_menu();
        self.scroll = sel as i32 * w;
        self.scroll_to = self.scroll;
        self.pop = Pop::Overview(sel);
        self.prep_overview();
        self.place_overview(0);
        self.ov_anim = Some((ticks(), true));
        println!("[home] overview of {} pages", self.npages);
    }

    /// The windows made ready for the overview: every page's icon strip and card window at its home place (as ordinary windows, not slid), the buttons' band, the bar under the
    /// chosen page.
    fn prep_overview(&mut self) {
        let (w, h) = self.size;
        let (by, bh) = page_band(w, h);
        for p in 0..self.npages {
            self.draw_page(p);
        }
        for k in 0..self.slides.len() {
            let _ = self.win.shift_page(self.slides[k].1, None);
        }
        self.sent_cx = Vec::new();
        self.slid = false;
        self.placed = true;
        for p in 0..MAX_PAGES {
            let win = self.pages[p];
            if p < self.npages {
                let _ = self.win.set_rect(win, 0, self.bar_h + by, w as u32, bh as u32);
                if !self.page_grid[p] {
                    // (a page without icons: its strip only carries the pane)
                    let _ = self.win.draw(win, &CommandList::new(), false);
                }
            } else {
                let _ = self.win.set_rect(win, 0, 0, 0, 0);
                let _ = self.win.set_scale(win, None);
                let _ = self.win.clear_glass(win, 0);
            }
        }
        for k in 0..self.cards.len() {
            let (p, win, home) = self.cards[k];
            if p < self.npages && !home.is_empty() {
                let _ = self.win.set_rect(win, home.x, home.y, home.w as u32, home.h as u32);
            } else {
                let _ = self.win.set_rect(win, 0, 0, 0, 0);
                let _ = self.win.set_scale(win, None);
            }
        }
        // the buttons' band: the menu's window, which rises from under the screen's edge
        let (_, add, del) = overview_rects(self.npages, 0, 0, w, h, self.bar_h);
        self.ov_off = 0;
        self.ov_snap = None;
        self.ov_drag = false;
        let mut l = CommandList::new();
        for (r, text, on) in [(add, "Add page", self.npages < MAX_PAGES), (del, "Delete page", self.npages > 1)] {
            let r = Rect::new(r.x, 0, r.w, r.h);
            // (a faint light inside the glass: the buttons lie over the dark lake, where the glass alone hardly shows)
            let _ = l.fill_round(r, r.h / 3, th().ink, if on { 34 } else { 14 });
            centred(&mut l, r, FaceId::Title, if on { primary() } else { disabled() }, text);
        }
        let _ = self.win.set_glass(self.menu, 0, (add.x, 0, add.w, add.h), button_glass(add));
        let _ = self.win.set_glass(self.menu, 1, (del.x, 0, del.w, del.h), button_glass(del));
        let _ = self.win.set_shadow(self.menu, 0, panel_shadow(1000));
        let _ = self.win.draw(self.menu, &l, false);
        let _ = self.win.set_rect(self.ghost, 0, 0, 0, 0);
    }


    /// The overview `t` thousandths of the way from the home screen (0: the page shown at its place, the size of the screen, the pages beside it to its sides, the dock in its place, the
    /// buttons under the screen's edge) to itself (1000): only windows placed and scaled, and the panes' glass set.
    fn place_overview(&mut self, t: i32) {
        let Pop::Overview(sel) = self.pop else { return };
        let (w, h) = self.size;
        let lerp = |a: i32, b: i32| a + (b - a) * t / 1000;
        let (thumbs, add, _) = overview_rects(self.npages, sel, self.ov_off, w, h, self.bar_h);
        let (by, bh) = page_band(w, h);
        let strip = Rect::new(0, self.bar_h + by, w, bh);
        // (the drawer's corners at the overview's size)
        let radius = (56 * w / thumbs.first().map_or(w, |t| t.w).max(1)).min(255);
        for (p, &end) in thumbs.iter().enumerate() {
            // (the page made smaller evenly, to the card's width: the card ends above the dock's place, so the pane is shorter than the screen in the page's own size)
            let full_h = h * end.w / w.max(1);
            let r = Rect::new(lerp((p as i32 - sel as i32) * w, end.x), lerp(0, end.y), lerp(w, end.w).max(1), lerp(h, full_h).max(1));
            let pane_h = lerp(h, end.h * w / end.w.max(1));
            let map = |q: Rect| Rect::new(r.x + q.x * r.w / w, r.y + q.y * r.h / h, (q.w * r.w / w).max(1), (q.h * r.h / h).max(1));
            let win = self.pages[p];
            let s = map(strip);
            let _ = self.win.set_scale(win, Some((s.x, s.y, s.w as u32, s.h as u32)));
            // (the page's pane: the card's size in the strip's coordinates, the app drawer's glass, which comes in as the page shrinks)
            let pane = { let t = th(); GlassSpec { blur: lerp(0, t.blur as i32) as u8, tint_alpha: lerp(0, t.tint_alpha as i32) as u8, ..t.glass(radius) } };
            let _ = self.win.set_glass(win, 0, (0, -strip.y, w, pane_h), pane);
            let _ = self.win.set_shadow(win, 0, panel_shadow(t));
            for k in 0..self.cards.len() {
                let (cp, cw, home) = self.cards[k];
                if cp == p && !home.is_empty() {
                    let c = map(home);
                    let _ = self.win.set_scale(cw, Some((c.x, c.y, c.w as u32, c.h as u32)));
                }
            }
        }

        // (the dock sinks under the screen's edge in the first half, then the buttons rise from under it)
        let d = self.dock_rect();
        let early = (2 * t).min(1000);
        let late = (t - 400).max(0) * 1000 / 600;
        if early >= 1000 {
            let _ = self.win.set_rect(self.dock, 0, 0, 0, 0);
        } else {
            self.place_dock((h - d.1) * early / 1000);
        }
        let _ = self.win.set_rect(self.menu, 0, h + (add.y - h) * late / 1000, w as u32, add.h as u32);
        // the names under the icons fade out in the first half of the way to the overview (and in again in the last half of the way back), in 16 steps: each is the pages drawn
        // again, the names' alpha the only thing that changed
        let level = ((500 - t).max(0) * 16 / 500) as u32;
        let alpha = NAME_ALPHA * level / 16;
        if alpha != self.name_alpha {
            self.name_alpha = alpha;
            for p in 0..self.npages {
                self.draw_page(p);
            }
        }
    }

    /// How far recents' home card has come (`card_progress`, thousandths) in steps of 25: each step redraws what fades.
    fn card_step(&self, card: i32) -> i32 {
        card.clamp(0, 1000) / 25 * 25
    }

    /// The drawer's glass `left` thousandths of its full strength (1000: as it is at rest).
    fn drawer_glass(&mut self, left: i32) {
        let (w, h) = self.size;
        let c = drawer_card(w, h, self.bar_h);
        let t = th();
        let g = GlassSpec { blur: (t.blur as i32 * left / 1000) as u8, tint_alpha: (t.tint_alpha as i32 * left / 1000) as u8, ..t.glass(56) };
        let _ = self.win.set_glass(self.drawer, 0, (0, 0, c.w, c.h), g);
        // (and what is in it: the icons' squares are fills, which the home card's fade leaves as they are)
        let _ = self.win.draw(self.drawer, &drawer_list(c.w, c.h, left.clamp(0, 1000) as u32), false);
    }

    /// Recents' home card while the drawer is open (as `overview_in_card`): the drawer stays where it is and fades as the card shrinks, back in if it grows again;
    /// gone, it is closed (and its glass whole again for the next time).
    fn drawer_in_card(&mut self, card: Option<i32>, at_once: bool) {
        let close = |s: &mut Self| {
            s.dr_fade = None;
            s.open = 0;
            s.open_to = 0;
            s.place_drawer();
            s.drawer_glass(1000);
        };
        if at_once {
            return close(self);
        }
        let Some(card) = card else {
            // (out of the card: the drawer is whole again, open as it was)
            if self.dr_fade.take().is_some() {
                self.drawer_glass(1000);
            }
            return;
        };
        let k = self.card_step(card);
        if self.dr_fade.is_none() {
            println!("[home] recents: the drawer fades out with the slide");
            // (it stays where it is: a finger that had it lets go of it)
            self.open_to = self.open;
            if matches!(self.touch, Touch::Drawer { .. }) {
                self.touch = Touch::None;
            }
        }
        if self.dr_fade == Some(k) {
            return;
        }
        if k >= 1000 {
            close(self);
            println!("[home] recents: the drawer is closed");
        } else {
            self.dr_fade = Some(k);
            self.drawer_glass(1000 - k);
        }
    }

    /// Recents' home card while a menu or folder is open (as `overview_in_card`): it closes as it does by hand (back into where it came from, fading), with the card
    /// instead of the clock; gone, it is put away. Out of the card again, it closes by the clock from where it got to.
    fn pop_in_card(&mut self, card: Option<i32>, at_once: bool) {
        if at_once {
            if self.pan.is_some() || self.pop_fade.is_some() {
                self.pop_fade = None;
                self.pop = Pop::None;
                self.hide_menu();
            }
            return;
        }
        let Some(card) = card else {
            if let (Some(k), Some(mut a)) = (self.pop_fade.take(), self.pan) {
                a.t0 = ticks().saturating_sub(k as u64 * a.ticks() / 1000);
                self.pan = Some(a);
            }
            return;
        };
        if self.pop_fade.is_none() {
            if !matches!(self.pop, Pop::Menu(..) | Pop::Folder(..)) && !self.pan.is_some_and(|a| a.phase == PanPhase::Closing) {
                return;
            }
            println!("[home] recents: the menu fades out with the slide");
            // (closing: the same as by hand, from as far open as it is; the clock is left out while the card has it)
            self.close_pop();
        }
        let Some(a) = self.pan else {
            self.pop_fade = None;
            return;
        };
        // (where its closing had got to when the card took it: from there to the end with the card)
        let from = match self.pop_fade {
            Some(_) => self.pop_from,
            None => 1000 - (ticks().saturating_sub(a.t0) * 1000 / a.ticks()).min(1000) as i32,
        };
        self.pop_from = from;
        let k = self.card_step(card);
        if self.pop_fade == Some(k) {
            return;
        }
        if k >= 1000 {
            self.pop_fade = None;
            self.hide_menu();
            println!("[home] recents: the menu is gone");
        } else {
            self.pop_fade = Some(k);
            self.place_pan(from * (1000 - k) / 1000);
        }
    }

    /// Recents' home card while the overview is open: `card` is its width (thousandths of the screen's), `None` once the home screen is out of the card again (the
    /// slide went back down) or hidden (`at_once`). The overview fades as the card shrinks to its size in recents (the drawer's), back in if it grows again; gone, the home
    /// screen is put back as it was.
    fn overview_in_card(&mut self, card: Option<i32>, at_once: bool) {
        if !matches!(self.pop, Pop::Overview(_)) {
            return;
        }
        if at_once {
            self.ov_fade = None;
            self.finish_close();
            self.fade_overview_buttons(1000);
            return;
        }
        let Some(card) = card else {
            // (out of the card: the overview is whole again)
            if self.ov_fade.take().is_some() {
                self.fade_overview(0);
            }
            return;
        };
        // (in 40 steps: each redraws the buttons' band)
        let k = self.card_step(card);
        if self.ov_fade.is_none() {
            println!("[home] recents: the overview fades out with the slide");
            self.ov_anim = None;
            self.ov_down = None;
            self.ov_drag = false;
            self.ov_snap = None;
            self.place_overview(1000);
        }
        if self.ov_fade == Some(k) {
            return;
        }
        if k >= 1000 {
            self.ov_fade = None;
            self.finish_close();
            self.fade_overview_buttons(1000);
            println!("[home] recents: the overview is gone");
        } else {
            self.ov_fade = Some(k);
            self.fade_overview(k);
        }
    }

    /// The overview `k` thousandths faded out: the pages' panes (their glass and shadow) and the buttons' band. What is in the pages fades with the home card already.
    fn fade_overview(&mut self, k: i32) {
        let (w, h) = self.size;
        let left = 1000 - k;
        let Pop::Overview(sel) = self.pop else { return };
        let (thumbs, _, _) = overview_rects(self.npages, sel, 0, w, h, self.bar_h);
        let (by, _) = page_band(w, h);
        let radius = (56 * w / thumbs.first().map_or(w, |t| t.w).max(1)).min(255);
        for (p, end) in thumbs.iter().enumerate() {
            let pane_h = end.h * w / end.w.max(1);
            let t = th();
            let pane = GlassSpec { blur: (t.blur as i32 * left / 1000) as u8, tint_alpha: (t.tint_alpha as i32 * left / 1000) as u8, ..t.glass(radius) };
            let _ = self.win.set_glass(self.pages[p], 0, (0, -(self.bar_h + by), w, pane_h), pane);
            let _ = self.win.set_shadow(self.pages[p], 0, panel_shadow(left));
        }
        self.fade_overview_buttons(k);
    }

    /// The overview's buttons `k` thousandths faded out (all of the way: put away).
    fn fade_overview_buttons(&mut self, k: i32) {
        let (w, h) = self.size;
        let (_, add, del) = overview_rects(self.npages, 0, 0, w, h, self.bar_h);
        if k >= 1000 {
            let _ = self.win.clear_glass(self.menu, 0);
            let _ = self.win.clear_glass(self.menu, 1);
            let _ = self.win.set_shadow(self.menu, 0, None);
            let _ = self.win.set_rect(self.menu, 0, 0, 0, 0);
            return;
        }
        let left = 1000 - k;
        let mut l = CommandList::new();
        for (r, text, on) in [(add, "Add page", self.npages < MAX_PAGES), (del, "Delete page", self.npages > 1)] {
            let r = Rect::new(r.x, 0, r.w, r.h);
            let a = |x: u32| (x as i32 * left / 1000) as u32;
            let _ = l.fill_round(r, r.h / 3, th().ink, a(if on { 34 } else { 14 }));
            centred(&mut l, r, FaceId::Title, a(if on { primary() } else { disabled() }), text);
        }
        for (i, r) in [add, del].into_iter().enumerate() {
            let g = button_glass(r);
            let g = GlassSpec { blur: (g.blur as i32 * left / 1000) as u8, tint_alpha: (g.tint_alpha as i32 * left / 1000) as u8, ..g };
            let _ = self.win.set_glass(self.menu, i, (r.x, 0, r.w, r.h), g);
        }
        let _ = self.win.set_shadow(self.menu, 0, panel_shadow(left));
        let _ = self.win.draw(self.menu, &l, false);
    }

    fn draw_overview(&mut self) {
        self.place_overview(1000);
    }

    /// A page added or deleted in the overview: the windows hold other pages now; they are placed as at rest, then made ready for the overview again.
    fn overview_again(&mut self) {
        self.layout();
        self.prep_overview();
        self.place_overview(1000);
    }

    /// The overview closes on the chosen page: it grows back to the screen's size (see `step`), then everything is placed as it was (there may be pages more or fewer).
    fn close_overview(&mut self) {
        if !matches!(self.pop, Pop::Overview(_)) || matches!(self.ov_anim, Some((_, false))) {
            return;
        }
        self.ov_down = None;
        self.ov_drag = false;
        self.ov_snap = None;
        self.ov_off = 0;
        self.ov_anim = Some((ticks(), false));
    }

    fn finish_close(&mut self) {
        let Pop::Overview(sel) = self.pop else { return };
        self.ov_down = None;
        self.scroll = sel.min(self.npages - 1) as i32 * self.size.0;
        self.scroll_to = self.scroll;
        // the windows placed as at rest (nothing is drawn again: a page added or deleted was laid out when it was), then the scales taken away: the page shown is where its
        // scaled picture was, the others have no size by then
        for p in 0..MAX_PAGES {
            if p >= self.npages || !self.page_grid[p] {
                let _ = self.win.set_rect(self.pages[p], 0, 0, 0, 0);
            }
        }
        self.placed = false;
        self.place_pages();
        self.place_dock(0);
        for p in 0..MAX_PAGES {
            let _ = self.win.clear_glass(self.pages[p], 0);
            let _ = self.win.set_scale(self.pages[p], None);
        }
        for k in 0..self.cards.len() {
            let _ = self.win.set_scale(self.cards[k].1, None);
        }
        let _ = self.win.set_rect(self.ghost, 0, 0, 0, 0);
        self.close_pop();
        // (the names under the icons are back: they faded in as the page grew, so this changes nothing but for a page added or deleted)
        self.name_alpha = NAME_ALPHA;
        for p in 0..self.npages {
            self.draw_page(p);
        }
    }

    /// A tap in the overview: a button, a page (chosen, or shown if it is chosen already), or the space round them (the chosen page is shown).
    fn overview_touch(&mut self, phase: Phase, x: i32, y: i32, sel: usize) {
        match phase {
            Phase::Down if self.ov_anim.is_none() && self.ov_snap.is_none() => {
                self.ov_down = Some((x, y));
                self.ov_drag = false;
            }
            Phase::Move => {
                // a sideways swipe drags the pages (less at either end: there is nothing further)
                let Some((x0, y0)) = self.ov_down else { return };
                let dx = x - x0;
                if self.ov_drag || (dx.abs() > SLOP && dx.abs() > (y - y0).abs()) {
                    self.ov_drag = true;
                    let end = (sel == 0 && dx > 0) || (sel + 1 >= self.npages && dx < 0);
                    self.ov_off = if end { dx / 3 } else { dx };
                    self.place_overview(1000);
                }
            }
            Phase::Up if self.ov_drag => {
                // let go: on the next page if it went a sixth of the screen that way, else back; settling from where the finger left it
                self.ov_down = None;
                self.ov_drag = false;
                let w = self.size.0;
                let n = if self.ov_off < -w / 6 && sel + 1 < self.npages {
                    sel + 1
                } else if self.ov_off > w / 6 && sel > 0 {
                    sel - 1
                } else {
                    sel
                };
                self.ov_off += (n as i32 - sel as i32) * w;
                self.ov_snap = Some((ticks(), self.ov_off));
                if n != sel {
                    self.pop = Pop::Overview(n);
                    println!("[home] overview: page {n} chosen by a swipe");
                }
                self.place_overview(1000);
            }
            Phase::Up => {
                let Some((x0, y0)) = self.ov_down.take() else { return };
                if (x - x0).abs() > SLOP || (y - y0).abs() > SLOP {
                    return;
                }
                let (w, h) = self.size;
                let (thumbs, add, del) = overview_rects(self.npages, sel, 0, w, h, self.bar_h);
                if add.contains(x, y) {
                    if self.npages < MAX_PAGES {
                        // (a new page at the end, with an icon grid and nothing on it, chosen)
                        let p = self.npages;
                        self.slots[p] = [None; SLOTS];
                        self.card_ids[p].clear();
                        self.page_grid[p] = true;
                        self.npages += 1;
                        self.pop = Pop::Overview(p);
                        self.save();
                        self.overview_again();
                    }
                } else if del.contains(x, y) {
                    if self.npages > 1 {
                        self.delete_page(sel);
                        self.pop = Pop::Overview(sel.min(self.npages - 1));
                        self.save();
                        self.overview_again();
                    }
                } else if let Some(p) = thumbs.iter().position(|t| t.contains(x, y)) {
                    if p == sel {
                        self.close_overview();
                    } else {
                        self.pop = Pop::Overview(p);
                        self.draw_overview();
                    }
                } else {
                    self.close_overview();
                }
            }
            Phase::Cancel => {
                self.ov_down = None;
                if self.ov_drag {
                    self.ov_drag = false;
                    self.ov_snap = Some((ticks(), self.ov_off));
                }
            }
            _ => {}
        }
    }

    /// Page `p` goes, and what was on it (its icons and folders, which stay in the drawer, and its cards); the pages after it move up one.
    fn delete_page(&mut self, p: usize) {
        if self.npages <= 1 || p >= self.npages {
            return;
        }
        for q in p..self.npages - 1 {
            self.slots[q] = self.slots[q + 1];
            self.page_grid[q] = self.page_grid[q + 1];
        }
        self.card_ids.remove(p);
        self.card_ids.push(Vec::new());
        let last = self.npages - 1;
        self.slots[last] = [None; SLOTS];
        self.page_grid[last] = true;
        self.npages -= 1;
    }

    /// The finger lifted: the drawer goes on the way it was being taken (up opens it, down closes it); a touch that did not move leaves it as it was.
    fn settle_drawer(&mut self) {
        if let Touch::Drawer { open0, moved, .. } = self.touch {
            let h = self.open_max();
            self.open_to = if !moved { open0 } else if self.open > open0 { h } else if self.open < open0 { 0 } else { open0 };
        }
        self.touch = Touch::None;
    }
}

/// Connect and make the windows; `None` while the window service is not up yet or has not made this program the launcher (the manager says so a moment after the session starts).
fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    *THEME.lock() = Some(win.theme().unwrap_or_default());
    let (sw, sh) = win.screen();
    let wall = win.create(Kind::Wallpaper, (0, 0), None).ok()?;
    let mut made: Vec<Window> = Vec::new();
    let mut ok = true;
    // (an icon strip and a card window for each page there can be, and the dock)
    for _ in 0..2 * MAX_PAGES + 1 {
        match win.create(Kind::Home, (sw / 2, sh / 3), None) {
            Ok(w) => made.push(w),
            Err(_) => ok = false,
        }
    }
    let drawer = win.create(Kind::Overlay, (0, 0), None);
    let menu = win.create(Kind::Overlay, (0, 0), None);
    let barw = win.create(Kind::Overlay, (0, 0), None);
    let fadew = win.create(Kind::Overlay, (0, 0), None);
    let ghost = win.create(Kind::Overlay, (0, 0), None);
    let dragw = win.create(Kind::Overlay, (0, 0), None);
    if !ok || drawer.is_err() || menu.is_err() || dragw.is_err() || ghost.is_err() || barw.is_err() || fadew.is_err() {
        for w in core::iter::once(wall).chain(made.iter().copied()).chain(drawer.ok()).chain(menu.ok()).chain(dragw.ok()).chain(ghost.ok()).chain(barw.ok()).chain(fadew.ok()) {
            win.destroy(w);
        }
        return None;
    }
    let (drawer, menu, dragw, ghost, barw, fadew) = (drawer.ok()?, menu.ok()?, dragw.ok()?, ghost.ok()?, barw.ok()?, fadew.ok()?);
    let _ = win.set_rect(fadew, 0, 0, 0, 0);
    let _ = win.set_title(fadew, "Closing panel");
    let _ = win.set_rect(barw, 0, 0, 0, 0);
    let _ = win.set_title(barw, "Remove bar");
    let _ = win.set_rect(ghost, 0, 0, 0, 0);
    let _ = win.set_title(ghost, "Landing place");
    let _ = win.set_rect(menu, 0, 0, 0, 0);
    let _ = win.set_rect(dragw, 0, 0, 0, 0);
    let _ = win.set_title(menu, "Menu");
    let _ = win.set_title(dragw, "Icon in hand");
    // (nothing of the drawer shows until it is pulled)
    let _ = win.set_rect(drawer, 0, 0, 0, 0);
    let _ = win.set_title(wall, "Wallpaper");
    let _ = win.set_title(drawer, "App drawer");
    let pages: [Window; MAX_PAGES] = core::array::from_fn(|p| made[p]);
    // the panels' shadows (each stays with its pane's number, drawn while the pane is there)
    for p in 0..MAX_PAGES {
        for i in 0..4 {
            let _ = win.set_shadow(made[MAX_PAGES + 1 + p], i, panel_shadow(1000));
        }
    }
    for (w, n) in [(drawer, 1), (menu, 2), (fadew, 1), (dragw, 1)] {
        for i in 0..n {
            let _ = win.set_shadow(w, i, panel_shadow(1000));
        }
    }
    let cards = (0..MAX_PAGES).map(|p| (p, made[MAX_PAGES + 1 + p], Rect::default())).collect();
    let mut ui = Ui {
        win,
        wall,
        pages,
        npages: FIRST_PAGES,
        page_grid: default_grids(),
        second: None,
        pinched: false,
        fpos: None,
        ov_down: None,
        ov_off: 0,
        ov_drag: false,
        fpanes: [MAX_GLASS; MAX_PAGES],
        ov_snap: None,
        ov_anim: None,
        ov_fade: None,
        dr_fade: None,
        pop_fade: None,
        pop_from: 1000,
        name_alpha: NAME_ALPHA,
        pan: None,
        menu_at: (0, 0),
        barw,
        fadew,
        dhold: None,
        fhold: None,
        fdwell: None,
        cards,
        dock: made[MAX_PAGES],
        drawer,
        menu,
        dragw,
        ghost,
        ghost_y: None,
        slots: default_slots(),
        folders: Vec::new(),
        folder_seq: 0,
        card_ids: default_cards(),
        card_y: [None; 4],
        cdrag: None,
        dragy: 0,
        edge: None,
        hold: None,
        drag: None,
        pop: Pop::None,
        swallow: false,
        finger: None,
        size: (sw as i32, sh as i32),
        bar_h: 40,
        scroll: 0,
        scroll_to: 0,
        open: 0,
        open_to: 0,
        dr_close: None,
        sent_open: -1,
        slides: Vec::new(),
        sent_cx: Vec::new(),
        slid: false,
        placed: false,
        pending: None,
        touch: Touch::None,
        pressed: None,
        shown_page: 0,
        minute: -1,
        known: Vec::new(),
    };
    let _ = refresh_apps();
    ui.slots = default_slots();
    let fresh = fs::metadata(LAYOUT_PATH).is_err();
    ui.load();
    ui.tidy();
    if fresh {
        ui.known = present_apps().into_iter().map(app_id).collect();
    }
    ui.place_new();
    ui.save();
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
            println!("[home] up on the window service; apps: {}", present_apps().iter().map(|&a| app_id(a)).collect::<Vec<_>>().join(", "));
            let mut listed = ticks();
            loop {
                let busy = ui.touch != Touch::None || ui.scroll != ui.scroll_to || ui.open != ui.open_to || ui.ov_anim.is_some() || ui.ov_snap.is_some() || ui.pan_moving();
                // (the overview opening or closing: a step every tick, the finest the clock has)
                if let Ok(e) = timeout(if ui.ov_anim.is_some() || ui.ov_snap.is_some() || ui.pan_moving() { 1 } else if busy { 2 } else { 10 }, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.step();
                // (every two seconds at rest: which apps are installed; the home screen follows when that changed)
                if !busy && ui.pop == Pop::None && ui.drag.is_none() && ticks().saturating_sub(listed) >= 200 {
                    listed = ticks();
                    ui.refresh();
                }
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
