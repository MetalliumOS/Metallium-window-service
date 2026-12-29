//! What the toolkit's controls look like, behind a C table: a **toolkit image** (`os/src/bin/uikit.rs`, the `uikit` package) that the program manager loads into every
//! application, so that a new look reaches apps that were not built again. An app without the image draws with its own built-in copy of the same functions.
//!
//! The painters keep nothing and allocate nothing: they are given the look and draw through the app's callbacks ([`Host`]). Everything that crosses is `repr(C)`: the
//! image and the app may be built apart. Change [`VERSION`] when a layout or a meaning here changes; a new call is a new field at the end of [`Painter`] (an app takes a
//! table at least as long as the one it knows).
//!
//! The table also has the toolkit's measures and the physics of scrolling ([`crate::scroll`]), so that those change with the image too. What works on the app's own
//! memory stays in the app: its window's loop, the editing of a text field, the layers of what scrolls.
//!
//! Code here runs from the image in another program's memory: it must call only what is in this module and pure functions, never [`current`].
#![allow(unsafe_code)]
use crate::scroll::{Scroll, TouchOut};
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, Ordering};

pub const MAGIC: u64 = u64::from_le_bytes(*b"MTLUIKIT");
pub const VERSION: u64 = 3;
/// Where the image is put, from the start of the application's image (the loader's window is 8 MiB; an app is far smaller).
pub const OFFSET: usize = 7 << 20;

/// The page, and a control that is off or at rest.
const PAGE: u32 = 0x000000;
const CONTROL: u32 = 0x333333;
const PRESSED: u32 = 0x666666;
const CHROME: u32 = 0x1F1F1F;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Text that crosses: `len` bytes of UTF-8 at `ptr`, borrowed for the call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Str {
    pub ptr: *const u8,
    pub len: usize,
}

impl Str {
    pub fn new(s: &str) -> Str {
        Str { ptr: s.as_ptr(), len: s.len() }
    }
    fn get<'a>(self) -> &'a str {
        // SAFETY: made by `Str::new` from a `&str` that outlives the call it is passed in (or by `lowered`, from characters).
        unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(self.ptr, self.len)) }
    }
}

/// An item of a menu.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Item {
    pub label: Str,
    pub enabled: u32,
}

/// The faces of text, by the number that crosses.
pub const CAPTION: u32 = 0;
pub const BODY: u32 = 1;
pub const TITLE: u32 = 2;
pub const LARGE: u32 = 3;
pub const DISPLAY: u32 = 4;
pub const MONO: u32 = 5;

/// The strengths of text, indexes of [`Style::ink_alpha`].
const PRIMARY: usize = 0;
const SECONDARY: usize = 1;
const DIM: usize = 2;
const DISABLED: usize = 3;

/// The app's side of a drawing: the calls the painters make back. `ctx` is handed back as it was given.
#[repr(C)]
pub struct Host {
    pub ctx: *mut c_void,
    pub fill: extern "C" fn(ctx: *mut c_void, r: Area, radius: i32, color: u32, alpha: u32),
    pub line: extern "C" fn(ctx: *mut c_void, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: u32),
    /// A filled polygon, `n` points (x, y pairs) in sixteenths of a pixel.
    pub poly: extern "C" fn(ctx: *mut c_void, points: *const [i32; 2], n: usize, color: u32),
    /// Cut the page open here: the wallpaper shows.
    pub hole: extern "C" fn(ctx: *mut c_void, r: Area),
    /// Text with its origin at (x, y).
    pub label: extern "C" fn(ctx: *mut c_void, x: i32, y: i32, face: u32, color: u32, alpha: u32, s: Str),
    /// The box a label at (0, 0) covers.
    pub measure: extern "C" fn(ctx: *mut c_void, face: u32, s: Str) -> Area,
    pub push_clip: extern "C" fn(ctx: *mut c_void, r: Area),
    pub pop_clip: extern "C" fn(ctx: *mut c_void),
}

/// The look, and what lies under the control.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Style {
    pub accent: u32,
    pub ink: u32,
    pub tile_alpha: u32,
    /// The strengths of text (of 255): primary, secondary, dim, disabled.
    pub ink_alpha: [u32; 4],
    /// The window lies over the wallpaper (an app's): the accent is a hole in the page.
    pub wallpaper: u32,
    /// The window's size (how thick outlines are, how wide margins).
    pub width: i32,
    pub height: i32,
}

/// What [`Painter::metric`] can be asked.
pub const MARGIN: u32 = 0;
pub const ROW_HEIGHT: u32 = 1;
pub const SWITCH_HEIGHT: u32 = 2;
pub const MENU_ITEM: u32 = 3;
pub const SLIDER_HEIGHT: u32 = 4;

/// The tones of [`Painter::tile`].
pub const TONE_CONTROL: u32 = 0;
pub const TONE_ACCENT: u32 = 1;
pub const TONE_CARD: u32 = 2;

/// The image's table: it is the first thing in the image.
#[repr(C)]
pub struct Painter {
    pub magic: u64,
    pub version: u64,
    /// The table's length in bytes.
    pub size: u64,
    pub tile: extern "C" fn(&Host, &Style, Area, tone: u32, pressed: u32),
    pub switch: extern "C" fn(&Host, &Style, Area, on: u32, enabled: u32),
    pub slider: extern "C" fn(&Host, &Style, Area, value: u32),
    pub button: extern "C" fn(&Host, &Style, Area, tone: u32, pressed: u32, label: Str),
    pub card: extern "C" fn(&Host, &Style, Area),
    /// A settings row. `switch`: 0 none, 1 off, 2 on.
    pub row: extern "C" fn(&Host, &Style, Area, title: Str, summary: Str, value: Str, switch: u32, enabled: u32, pressed: u32),
    /// A page's title at the top of `content`; where what follows starts.
    pub title: extern "C" fn(&Host, &Style, content: Area, s: Str) -> i32,
    /// A section's heading; its height.
    pub section: extern "C" fn(&Host, &Style, x: i32, y: i32, s: Str) -> i32,
    /// A text field's body; where its text goes.
    pub field_body: extern "C" fn(&Host, &Style, Area, focused: u32) -> Area,
    /// A text field with its text, the cursor before byte `cursor`.
    pub field: extern "C" fn(&Host, &Style, Area, text: Str, cursor: usize, focused: u32, hint: Str),
    pub metric: extern "C" fn(&Host, &Style, which: u32) -> i32,
    pub menu_rect: extern "C" fn(&Host, screen: Area, top: i32, bottom: i32, x: i32, y: i32, items: *const Item, n: usize) -> Area,
    /// The item at (x, y) of a menu's window `w` wide, or -1.
    pub menu_item_at: extern "C" fn(w: i32, n: usize, x: i32, y: i32) -> i32,
    pub menu_draw: extern "C" fn(&Host, &Style, w: i32, h: i32, items: *const Item, n: usize, pressed: i32, shown: u32),
    pub scroll_set_bounds: extern "C" fn(&mut Scroll, view: i32, content: i32),
    pub scroll_reveal: extern "C" fn(&mut Scroll, y: i32, h: i32),
    pub scroll_update: extern "C" fn(&mut Scroll, now: u64),
    pub scroll_pointer: extern "C" fn(&mut Scroll, at: Area, id: u32, phase: u32, x: i32, y: i32, now: u64) -> TouchOut,
    /// A slider whose line is a row of `n` colours, its thumb at `value` (of 100), or none (-1).
    pub color_slider: extern "C" fn(&Host, &Style, Area, colors: *const u32, n: usize, value: i32),
    /// A colour to choose from, framed when it is the one chosen.
    pub swatch: extern "C" fn(&Host, &Style, Area, color: u32, chosen: u32),
    /// How far something is, of 1000.
    pub progress: extern "C" fn(&Host, &Style, Area, done: u32),
}

/// The painters as built into this program.
pub const BUILT_IN: Painter = Painter {
    magic: MAGIC,
    version: VERSION,
    size: core::mem::size_of::<Painter>() as u64,
    tile,
    switch,
    slider,
    button,
    card,
    row,
    title,
    section,
    field_body,
    field,
    metric,
    menu_rect,
    menu_item_at,
    menu_draw,
    scroll_set_bounds: crate::scroll::set_bounds,
    scroll_reveal: crate::scroll::reveal,
    scroll_update: crate::scroll::update,
    scroll_pointer: crate::scroll::pointer,
    color_slider,
    swatch,
    progress,
};

static CURRENT: AtomicPtr<Painter> = AtomicPtr::new(core::ptr::null_mut());

/// The painters this program uses: the toolkit image's, when the program manager loaded one, else its own.
pub fn current() -> &'static Painter {
    let p = CURRENT.load(Ordering::Acquire);
    // SAFETY: only ever set to a `&'static Painter` below.
    if let Some(p) = unsafe { p.as_ref() } {
        return p;
    }
    let found = find();
    CURRENT.store(found as *const Painter as *mut Painter, Ordering::Release);
    found
}

#[cfg(not(feature = "os"))]
fn find() -> &'static Painter {
    &BUILT_IN
}

#[cfg(feature = "os")]
fn find() -> &'static Painter {
    extern "C" {
        /// The start of this program's image (the linker script's).
        static __image_base: u8;
    }
    if metallium_programs::env::var("UIKIT").is_none() {
        return &BUILT_IN;
    }
    // SAFETY: `UIKIT` is set only when the loader put the image at this offset of the program's image window, read-only or executable, before the program started;
    // it stays for as long as the program. Its first three words are read before it is taken for a table.
    unsafe {
        let at = core::ptr::addr_of!(__image_base).add(OFFSET);
        let [magic, version, size] = at.cast::<[u64; 3]>().read();
        if magic == MAGIC && version == VERSION && size >= core::mem::size_of::<Painter>() as u64 {
            &*at.cast::<Painter>()
        } else {
            &BUILT_IN
        }
    }
}

impl Host {
    fn fill(&self, r: Area, radius: i32, color: u32, alpha: u32) {
        (self.fill)(self.ctx, r, radius, color, alpha)
    }
    fn hole(&self, r: Area) {
        (self.hole)(self.ctx, r)
    }
    fn label(&self, x: i32, y: i32, face: u32, color: u32, alpha: u32, s: Str) {
        (self.label)(self.ctx, x, y, face, color, alpha, s)
    }
    fn measure(&self, face: u32, s: Str) -> Area {
        (self.measure)(self.ctx, face, s)
    }
    fn height(&self, face: u32) -> i32 {
        self.measure(face, Str::new("Ag")).h
    }
    fn push_clip(&self, r: Area) {
        (self.push_clip)(self.ctx, r)
    }
    fn pop_clip(&self) {
        (self.pop_clip)(self.ctx)
    }
}

fn area(x: i32, y: i32, w: i32, h: i32) -> Area {
    Area { x, y, w, h }
}

fn mix(a: u32, b: u32, t: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 0xFF) * (255 - t.min(255)) + ((b >> s) & 0xFF) * t.min(255)) / 255 << s;
    ch(16) | ch(8) | ch(0)
}

/// An outline `w` wide just inside `r` (square).
fn outline(h: &Host, r: Area, w: i32, color: u32) {
    h.fill(area(r.x, r.y, r.w, w), 0, color, 255);
    h.fill(area(r.x, r.y + r.h - w, r.w, w), 0, color, 255);
    h.fill(area(r.x, r.y + w, w, (r.h - 2 * w).max(0)), 0, color, 255);
    h.fill(area(r.x + r.w - w, r.y + w, w, (r.h - 2 * w).max(0)), 0, color, 255);
}

/// A control's body: square and solid, lighter while pressed. The accent's, over the wallpaper, is as Start's tiles are.
pub extern "C" fn tile(h: &Host, s: &Style, r: Area, tone: u32, pressed: u32) {
    let pressed = pressed != 0;
    if tone == TONE_ACCENT && s.wallpaper != 0 {
        h.hole(r);
        h.fill(r, 0, s.accent, s.tile_alpha);
        if pressed {
            outline(h, r, (r.w.min(r.h) / 20).max(6), PAGE);
        }
        return;
    }
    let color = match (tone, pressed) {
        (TONE_ACCENT, false) => s.accent,
        (TONE_ACCENT, true) => mix(s.accent, 0xFFFFFF, 60),
        (_, true) => PRESSED,
        (TONE_CARD, false) => CHROME,
        _ => CONTROL,
    };
    h.fill(r, 0, color, 255);
}

/// An on/off switch, square. Off, an outline with its knob at the left; on, filled with the accent (over the wallpaper, a hole with the accent over it), the knob at the right.
pub extern "C" fn switch(h: &Host, s: &Style, r: Area, on: u32, enabled: u32) {
    let (on, a) = (on != 0, if enabled != 0 { 255 } else { s.ink_alpha[DISABLED] });
    let ink = mix(PAGE, s.ink, a);
    if on && s.wallpaper != 0 {
        h.hole(r);
        h.fill(r, 0, s.accent, s.tile_alpha * a / 255);
    } else if on {
        h.fill(r, 0, mix(PAGE, s.accent, a), 255);
    } else {
        outline(h, r, (s.width / 190).max(2), ink);
    }
    let k = r.h / 2;
    let pad = (r.h - k) / 2;
    let kx = if on { r.x + r.w - pad - k } else { r.x + pad };
    h.fill(area(kx, r.y + pad, k, k), 0, ink, 255);
}

/// A slider (0 to 100): a line, the accent up to the value, and a square thumb standing across it. Over the wallpaper the hole is all of `r`, whatever the value (so
/// that dragging does not move it), and the page is painted back round the line and the thumb.
pub extern "C" fn slider(h: &Host, s: &Style, r: Area, value: u32) {
    let r = slider_area(h, r);
    let th = (r.h / 5).max(6);
    let y = r.y + (r.h - th) / 2;
    let tw = (r.h / 3).max(8);
    let fw = r.w * value.min(100) as i32 / 100;
    let tx = (r.x + fw - tw / 2).clamp(r.x, r.x + r.w - tw);
    let thumb = area(tx, r.y, tw, r.h);
    if s.wallpaper == 0 {
        // (the accent lifted so that a dark one shows on black)
        let c = readable(s.accent);
        h.fill(area(r.x, y, r.w, th), 0, PRESSED, 255);
        h.fill(area(r.x, y, fw, th), 0, c, 255);
        h.fill(thumb, 0, c, 255);
        return;
    }
    h.hole(r);
    let right = tx + tw;
    // (the page back: above and below the line left of the thumb, and everything right of it, where the rest of the line then goes)
    h.fill(area(r.x, r.y, tx - r.x, y - r.y), 0, PAGE, 255);
    h.fill(area(r.x, y + th, tx - r.x, r.y + r.h - y - th), 0, PAGE, 255);
    h.fill(area(right, r.y, r.x + r.w - right, r.h), 0, PAGE, 255);
    h.fill(area(right, y, r.x + r.w - right, th), 0, PRESSED, 255);
    h.fill(area(r.x, y, tx - r.x, th), 0, s.accent, s.tile_alpha);
    h.fill(thumb, 0, s.accent, s.tile_alpha);
}

/// The accent lifted toward white until it can be read on black.
pub fn readable(c: u32) -> u32 {
    let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
    let luma = (r * 299 + g * 587 + b * 114) / 1000;
    if luma >= 150 {
        return c & 0xFF_FFFF;
    }
    let k = 150 - luma;
    let lift = |v: u32| v + (255 - v) * k / 190;
    lift(r) << 16 | lift(g) << 8 | lift(b)
}

/// A button: its body and its label in the middle.
pub extern "C" fn button(h: &Host, s: &Style, r: Area, tone: u32, pressed: u32, label: Str) {
    tile(h, s, r, tone, pressed);
    let face = if r.h >= 120 { LARGE } else { TITLE };
    let b = h.measure(face, label);
    h.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, s.ink, s.ink_alpha[PRIMARY], label);
}

/// A card (a group of things, a notification): a square a step lighter than the page.
pub extern "C" fn card(h: &Host, _s: &Style, r: Area) {
    h.fill(r, 0, CHROME, 255);
}

fn margin(s: &Style) -> i32 {
    s.width.min(s.height) / 22
}

fn row_height(h: &Host) -> i32 {
    let (th, sh) = (h.height(TITLE), h.height(BODY));
    th + 8 + sh + 2 * (th * 3 / 5).max(16)
}

fn switch_height(h: &Host) -> i32 {
    h.height(TITLE) * 6 / 5
}

pub extern "C" fn metric(h: &Host, s: &Style, which: u32) -> i32 {
    match which {
        MARGIN => margin(s),
        ROW_HEIGHT => row_height(h),
        SWITCH_HEIGHT => switch_height(h),
        MENU_ITEM => MENU_ITEM_H,
        SLIDER_HEIGHT => slider_height(h),
        _ => 0,
    }
}

/// A row of a settings list: the title, under it the summary if there is one; at its right the value or a switch. Lit while pressed.
pub extern "C" fn row(h: &Host, s: &Style, r: Area, title: Str, summary: Str, value: Str, toggle: u32, enabled: u32, pressed: u32) {
    let pad = (r.h / 5).max(12);
    let sh_h = switch_height(h);
    let at = area(r.x + r.w - pad - 2 * sh_h, r.y + (r.h - sh_h) / 2, 2 * sh_h, sh_h);
    let pressed = pressed != 0;
    if pressed {
        if toggle == 2 && s.wallpaper != 0 {
            // (the highlight goes round a switch that is a hole)
            h.fill(area(r.x, r.y, r.w, at.y - r.y), 0, CONTROL, 255);
            h.fill(area(r.x, at.y + at.h, r.w, r.y + r.h - at.y - at.h), 0, CONTROL, 255);
            h.fill(area(r.x, at.y, at.x - r.x, at.h), 0, CONTROL, 255);
            h.fill(area(at.x + at.w, at.y, r.x + r.w - at.x - at.w, at.h), 0, CONTROL, 255);
        } else {
            h.fill(r, 0, CONTROL, 255);
        }
    }
    let (th, sh) = (h.height(TITLE), h.height(BODY));
    let gap = 8;
    let y = if summary.len == 0 { r.y + (r.h - th) / 2 } else { r.y + (r.h - th - gap - sh) / 2 };
    let right = r.x + r.w - pad;
    // (the title and the summary end before the value or the switch: cut there, not drawn over it)
    let vw = if value.len != 0 { h.measure(BODY, value).w + pad } else if toggle != 0 { at.w + pad } else { 0 };
    h.push_clip(area(r.x, r.y, (right - vw - r.x).max(0), r.h));
    h.label(r.x + pad, y, TITLE, s.ink, s.ink_alpha[PRIMARY], title);
    if summary.len != 0 {
        h.label(r.x + pad, y + th + gap, BODY, s.ink, s.ink_alpha[DIM], summary);
    }
    h.pop_clip();
    if value.len != 0 {
        h.label(right - h.measure(BODY, value).w, r.y + (r.h - sh) / 2, BODY, s.ink, s.ink_alpha[SECONDARY], value);
    }
    if toggle != 0 {
        switch(h, s, at, (toggle == 2) as u32, enabled);
    }
}

pub extern "C" fn title(h: &Host, s: &Style, content: Area, text: Str) -> i32 {
    h.label(content.x, content.y, LARGE, s.ink, s.ink_alpha[PRIMARY], text);
    content.y + h.measure(LARGE, text).h + margin(s)
}

/// A section's heading: its first letter a capital and the rest small.
pub extern "C" fn section(h: &Host, s: &Style, x: i32, y: i32, text: Str) -> i32 {
    let mut buf = [0u8; 96];
    let mut n = 0;
    for (i, c) in text.get().chars().enumerate() {
        let c = if i == 0 { c.to_uppercase().next() } else { c.to_lowercase().next() };
        let Some(c) = c else { continue };
        if n + c.len_utf8() > buf.len() {
            break;
        }
        n += c.encode_utf8(&mut buf[n..]).len();
    }
    h.label(x, y, TITLE, s.ink, s.ink_alpha[PRIMARY], Str { ptr: buf.as_ptr(), len: n });
    h.height(TITLE)
}

const FIELD: u32 = 0x000000;
const FIELD_BORDER: u32 = 0x7A7A7A;
const FIELD_FOCUSED: u32 = 0xFFFFFF;

/// A text box: square, dark with a grey border; while typed in, white with the accent round it.
pub extern "C" fn field_body(h: &Host, s: &Style, r: Area, focused: u32) -> Area {
    let focused = focused != 0;
    h.fill(r, 0, if focused { FIELD_FOCUSED } else { FIELD }, 255);
    outline(h, r, (r.w.max(r.h * 4) / 190).max(3), if focused { s.accent } else { FIELD_BORDER });
    let pad = (r.h / 4).max(12);
    area(r.x + pad, r.y, (r.w - 2 * pad).max(0), r.h)
}

pub extern "C" fn field(h: &Host, s: &Style, r: Area, text: Str, cursor: usize, focused: u32, hint: Str) {
    let inner = field_body(h, s, r, focused);
    let typing = focused != 0;
    let (ink, faint) = if typing { (0x000000, 0x666666) } else { (0xFFFFFF, 0x9A9A9A) };
    let y = r.y + (r.h - h.height(BODY)) / 2;
    h.push_clip(inner);
    if text.len == 0 {
        h.label(inner.x, y, BODY, faint, 255, hint);
    }
    let all = text.get();
    let before = h.measure(BODY, Str::new(all.get(..cursor).unwrap_or(all))).w;
    // (longer text than fits scrolls so that the cursor stays in sight)
    let shift = (before - inner.w + 8).max(0);
    if text.len != 0 {
        h.label(inner.x - shift, y, BODY, ink, 255, text);
    }
    if typing {
        h.fill(area(inner.x - shift + before, r.y + r.h / 5, 3, r.h * 3 / 5), 0, 0x000000, 255);
    }
    h.pop_clip();
}

/// A menu's rows, and the room above the first and below the last.
pub const MENU_ITEM_H: i32 = 126;
const MENU_PAD: i32 = 12;
const MENU: u32 = 0x2B2B2B;
const MENU_EDGE: u32 = 0x767676;

fn items<'a>(p: *const Item, n: usize) -> &'a [Item] {
    // SAFETY: the app passes `n` items that live through the call.
    if n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, n) } }
}

/// Where a menu opens for a press at (x, y): above the finger if it fits, else below it, inside the screen less its bars.
pub extern "C" fn menu_rect(h: &Host, screen: Area, top: i32, bottom: i32, x: i32, y: i32, list: *const Item, n: usize) -> Area {
    let (w, hh) = (screen.w, screen.h);
    let widest = items(list, n).iter().map(|i| h.measure(BODY, i.label).w).max().unwrap_or(0);
    let mw = (w * 56 / 100).max(widest + 2 * (w / 12)).min(w - 40);
    let mh = n as i32 * MENU_ITEM_H + 2 * MENU_PAD;
    let mx = (x - mw / 2).clamp(20, (w - mw - 20).max(20));
    let (top, bottom) = (top + 10, hh - bottom - 10);
    let my = if y - mh - 40 >= top { y - mh - 40 } else { y + 40 };
    area(mx, my.min(bottom - mh).max(top), mw, mh)
}

pub extern "C" fn menu_item_at(w: i32, n: usize, x: i32, y: i32) -> i32 {
    if x < 0 || x >= w || y < MENU_PAD {
        return -1;
    }
    let i = ((y - MENU_PAD) / MENU_ITEM_H) as usize;
    if i < n { i as i32 } else { -1 }
}

/// A menu's picture: a dark grey square with a thin edge, its items as written, the pressed one lighter, all of it at `shown` (of 255: it fades in and out).
pub extern "C" fn menu_draw(h: &Host, s: &Style, w: i32, hh: i32, list: *const Item, n: usize, pressed: i32, shown: u32) {
    let k = |a: u32| a * shown.min(255) / 255;
    let all = area(0, 0, w, hh);
    h.fill(all, 0, MENU, k(255));
    for side in [area(0, 0, w, 2), area(0, hh - 2, w, 2), area(0, 2, 2, (hh - 4).max(0)), area(w - 2, 2, 2, (hh - 4).max(0))] {
        h.fill(side, 0, MENU_EDGE, k(255));
    }
    for (i, item) in items(list, n).iter().enumerate() {
        let y = MENU_PAD + i as i32 * MENU_ITEM_H;
        if pressed == i as i32 && item.enabled != 0 {
            h.fill(area(2, y, w - 4, MENU_ITEM_H), 0, PRESSED, k(255));
        }
        let strength = s.ink_alpha[if item.enabled != 0 { PRIMARY } else { DISABLED }];
        let b = h.measure(BODY, item.label);
        h.label(w / 12, y + (MENU_ITEM_H - b.h) / 2 - b.y, BODY, s.ink, k(strength), item.label);
    }
}

/// Every slider is this high, whatever the app asks: its thumb and line go by it.
fn slider_height(h: &Host) -> i32 {
    row_height(h) / 2
}

/// The slider's own place in the middle of `r`.
fn slider_area(h: &Host, r: Area) -> Area {
    let sh = slider_height(h);
    area(r.x, r.y + (r.h - sh) / 2, r.w, sh)
}

pub extern "C" fn color_slider(h: &Host, _s: &Style, r: Area, colors: *const u32, n: usize, value: i32) {
    let r = slider_area(h, r);
    // SAFETY: the app passes `n` colours that live through the call.
    let colors = if n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(colors, n) } };
    for (k, color) in colors.iter().enumerate() {
        let (x0, x1) = (r.x + r.w * k as i32 / n as i32, r.x + r.w * (k as i32 + 1) / n as i32);
        h.fill(area(x0, r.y + r.h / 4, x1 - x0, r.h / 2), 0, *color, 255);
    }
    if value >= 0 {
        let tw = (r.h / 3).max(8);
        let tx = (r.x + r.w * value.min(100) / 100 - tw / 2).clamp(r.x, r.x + r.w - tw);
        h.fill(area(tx, r.y, tw, r.h), 0, 0xFFFFFF, 255);
    }
}

pub extern "C" fn swatch(h: &Host, s: &Style, r: Area, color: u32, chosen: u32) {
    if chosen != 0 {
        h.fill(r, 0, s.ink, 255);
        h.fill(area(r.x + 6, r.y + 6, r.w - 12, r.h - 12), 0, color, 255);
    } else {
        h.fill(r, 0, color, 255);
    }
}

pub extern "C" fn progress(h: &Host, s: &Style, r: Area, done: u32) {
    h.fill(r, 0, CHROME, 255);
    h.fill(area(r.x, r.y, (r.w as i64 * done.min(1000) as i64 / 1000) as i32, r.h), 0, readable(s.accent), 255);
}
