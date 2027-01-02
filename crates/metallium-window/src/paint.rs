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
use metallium_window_proto::Theme;
use core::sync::atomic::{AtomicPtr, Ordering};

pub const MAGIC: u64 = u64::from_le_bytes(*b"MTLUIKIT");
pub const VERSION: u64 = 5;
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
    pub plain: u32,
    pub ink: u32,
    pub magic: u32,
    /// The strengths of text (of 255): primary, secondary, dim, disabled.
    pub ink_alpha: [u32; 4],
    /// The window lies over the wallpaper (an app's): Magic is a hole in the page.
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

/// Where a stepper in a row `r` has its minus and its plus.
pub fn stepper_parts(r: Area) -> (Area, Area) {
    let pad = (r.h / 5).max(12);
    let side = r.h * 3 / 4;
    let y = r.y + (r.h - side) / 2;
    let plus = area(r.x + r.w - pad - side, y, side, side);
    // (between them the value, as wide as two buttons and a little)
    (area(plus.x - side * 9 / 4 - side, y, side, side), plus)
}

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
    /// A colour to choose from, framed when it is the one chosen.
    pub swatch: extern "C" fn(&Host, &Style, Area, color: u32, chosen: u32),
    /// How far something is, of 1000.
    pub progress: extern "C" fn(&Host, &Style, Area, done: u32),
    /// A symbol ([`ICON_WIFI`] and the others) in the middle of the area, as big as its shorter side.
    pub icon: extern "C" fn(&Host, &Style, Area, which: u32, color: u32),
    /// A row of a list with a symbol at its left: see [`list_row`].
    pub list_row: extern "C" fn(&Host, &Style, Area, icon: u32, title: Str, summary: Str, value: Str, flags: u32, pressed: u32),
    /// A group's heading in a list, small, Magic over the wallpaper; its height.
    pub heading: extern "C" fn(&Host, &Style, x: i32, y: i32, s: Str) -> i32,
    /// The figure a page is about, large, with a line under it; its height.
    pub hero: extern "C" fn(&Host, &Style, x: i32, y: i32, figure: Str, caption: Str) -> i32,
    /// [`slider_fine`]: a slider at a value of 0 to 10 000.
    pub slider_fine: extern "C" fn(&Host, &Style, Area, value: u32),
    /// [`checkbox`]: a box that is ticked or not, with its label.
    pub checkbox: extern "C" fn(&Host, &Style, Area, label: Str, checked: u32, enabled: u32, pressed: u32),
    /// A row with a radio button.
    pub radio: extern "C" fn(&Host, &Style, Area, label: Str, chosen: u32, enabled: u32, pressed: u32),
    /// A row with a dropdown's box: what is chosen, and an arrow down.
    pub dropdown: extern "C" fn(&Host, &Style, Area, label: Str, value: Str, enabled: u32, pressed: u32),
    /// A row with a number stepper ([`stepper_parts`]); `pressed`: 0 none, 1 minus, 2 plus.
    pub stepper: extern "C" fn(&Host, &Style, Area, label: Str, value: Str, pressed: u32),
    /// The box of a text field of several lines; where its text goes.
    pub text_area: extern "C" fn(&Host, &Style, Area, focused: u32) -> Area,
    /// One tab of a row of tabs.
    pub tab: extern "C" fn(&Host, &Style, Area, label: Str, chosen: u32),
    /// Dots going round: work of unknown length, at step `phase`.
    pub spinner: extern "C" fn(&Host, &Style, Area, phase: u32),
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
    swatch,
    progress,
    icon,
    list_row,
    heading,
    hero,
    slider_fine,
    checkbox,
    radio,
    dropdown,
    stepper,
    text_area,
    tab,
    spinner,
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

/// A control's body: square and solid, never Magic; lighter under a finger.
pub extern "C" fn tile(h: &Host, s: &Style, r: Area, tone: u32, pressed: u32) {
    let color = match (tone, pressed != 0) {
        (TONE_ACCENT, false) => s.plain,
        (TONE_ACCENT, true) => mix(s.plain, 0xFFFFFF, 60),
        (_, true) => s.plain,
        (TONE_CARD, false) => CHROME,
        _ => CONTROL,
    };
    h.fill(r, 0, color, 255);
}

/// An on/off switch, square. Off, an outline with its knob at the left; on, filled grey (over the wallpaper, a hole with the accent over it), the knob at the right.
pub extern "C" fn switch(h: &Host, s: &Style, r: Area, on: u32, enabled: u32) {
    let (on, a) = (on != 0, if enabled != 0 { 255 } else { s.ink_alpha[DISABLED] });
    let ink = mix(PAGE, s.ink, a);
    if on && s.wallpaper != 0 {
        h.hole(r);
        h.fill(r, 0, s.plain, s.magic * a / 255);
    } else if on {
        h.fill(r, 0, mix(PAGE, s.plain, a), 255);
    } else if enabled != 0 && s.wallpaper != 0 {
        // (off: an outline of the blurred wallpaper as Magic is, as strong as on's, black in the middle)
        let w = (r.h / 8).max(3);
        h.hole(r);
        h.fill(r, 0, s.plain, s.magic);
        // (the black goes round the square, which is the same wallpaper and tint as the outline)
        let k = r.h / 2;
        let pad = (r.h - k) / 2;
        let (x, y, right, bottom) = (r.x + pad, r.y + pad, r.x + r.w - w, r.y + r.h - w);
        h.fill(area(r.x + w, r.y + w, r.w - 2 * w, y - r.y - w), 0, PAGE, 255);
        h.fill(area(r.x + w, y + k, r.w - 2 * w, bottom - y - k), 0, PAGE, 255);
        h.fill(area(r.x + w, y, x - r.x - w, k), 0, PAGE, 255);
        h.fill(area(x + k, y, right - x - k, k), 0, PAGE, 255);
        return;
    } else {
        outline(h, r, (s.width / 190).max(2), ink);
    }
    let k = r.h / 2;
    let pad = (r.h - k) / 2;
    let kx = if on { r.x + r.w - pad - k } else { r.x + pad };
    let knob = if on && enabled != 0 { PAGE } else { ink };
    h.fill(area(kx, r.y + pad, k, k), 0, knob, 255);
}

/// A check box at the left of `r` with `label` after it: a square as high as a switch. Checked, it is Magic with a black tick (grey without a wallpaper), as a switch
/// that is on; not, an outline, as a switch that is off. Lit while `pressed`; dimmed when it cannot be used.
pub extern "C" fn checkbox(h: &Host, s: &Style, r: Area, label: Str, checked: u32, enabled: u32, pressed: u32) {
    let (checked, enabled) = (checked != 0, enabled != 0);
    let a = if enabled { 255 } else { s.ink_alpha[DISABLED] };
    let ink = mix(PAGE, s.ink, a);
    let side = switch_height(h);
    let pad = (r.h / 5).max(12);
    let b = area(r.x + pad, r.y + (r.h - side) / 2, side, side);
    let wall = s.wallpaper != 0 && (checked || enabled);
    if pressed != 0 && enabled {
        // (the highlight goes round a box that is a hole)
        if wall {
            h.fill(area(r.x, r.y, r.w, b.y - r.y), 0, CONTROL, 255);
            h.fill(area(r.x, b.y + side, r.w, r.y + r.h - b.y - side), 0, CONTROL, 255);
            h.fill(area(r.x, b.y, b.x - r.x, side), 0, CONTROL, 255);
            h.fill(area(b.x + side, b.y, r.x + r.w - b.x - side, side), 0, CONTROL, 255);
        } else {
            h.fill(r, 0, CONTROL, 255);
        }
    }
    if wall {
        h.hole(b);
        h.fill(b, 0, s.plain, if checked { s.magic * a / 255 } else { s.magic });
        if !checked {
            let w = (side / 8).max(3);
            h.fill(area(b.x + w, b.y + w, side - 2 * w, side - 2 * w), 0, PAGE, 255);
        }
    } else if checked {
        h.fill(b, 0, mix(PAGE, s.plain, a), 255);
    } else {
        outline(h, b, (s.width / 190).max(2), ink);
    }
    if checked {
        // (the tick: down to a point a third of the way across, then up; the line callback takes sixteenths of a pixel)
        let at = |px: i32, py: i32| ((b.x * 16 + side * 16 * px / 100), (b.y * 16 + side * 16 * py / 100));
        let (from, low, to) = (at(22, 52), at(42, 72), at(78, 30));
        let w = (side / 9).max(3) * 16;
        (h.line)(h.ctx, from.0, from.1, low.0, low.1, w, PAGE);
        (h.line)(h.ctx, low.0, low.1, to.0, to.1, w, PAGE);
    }
    let x = b.x + side + pad;
    h.push_clip(area(x, r.y, (r.x + r.w - x).max(0), r.h));
    h.label(x, r.y + (r.h - h.height(TITLE)) / 2, TITLE, s.ink, s.ink_alpha[if enabled { PRIMARY } else { DISABLED }], label);
    h.pop_clip();
}

/// A slider (0 to 100): a line, filled up to the value, and a square thumb standing across it. Over the wallpaper the hole is all of `r`, whatever the value (so
/// that dragging does not move it), and the page is painted back round the line and the thumb.
/// What of a [`slider`] in `r` is Magic: the line left of the thumb, and the thumb.
pub(crate) fn slider_accent(h: &Host, r: Area, value: u32) -> [Area; 2] {
    let r = slider_area(h, r);
    let th = line_height(r.h);
    let tw = (r.h / 3).max(8);
    let tx = (r.x + r.w * value.min(100) as i32 / 100 - tw / 2).clamp(r.x, r.x + r.w - tw);
    [area(r.x, r.y + (r.h - th) / 2, tx - r.x, th), area(tx, r.y, tw, r.h)]
}

/// A radio button in a row of `r`, with its label. Chosen, it is a disc of Magic with a black dot (what is chosen is Magic); else a ring.
pub extern "C" fn radio(h: &Host, s: &Style, r: Area, label: Str, chosen: u32, enabled: u32, pressed: u32) {
    let (chosen, enabled) = (chosen != 0, enabled != 0);
    let a = if enabled { 255 } else { s.ink_alpha[DISABLED] };
    let ink = mix(PAGE, s.ink, a);
    let side = switch_height(h);
    let pad = (r.h / 5).max(12);
    let b = area(r.x + pad, r.y + (r.h - side) / 2, side, side);
    let lit = pressed != 0 && enabled;
    let under = if lit { CONTROL } else { PAGE };
    let wall = s.wallpaper != 0 && chosen;
    if lit {
        // (the highlight goes round the button, which may be a hole)
        h.fill(area(r.x, r.y, r.w, b.y - r.y), 0, CONTROL, 255);
        h.fill(area(r.x, b.y + side, r.w, r.y + r.h - b.y - side), 0, CONTROL, 255);
        h.fill(area(r.x, b.y, b.x - r.x, side), 0, CONTROL, 255);
        h.fill(area(b.x + side, b.y, r.x + r.w - b.x - side, side), 0, CONTROL, 255);
    }
    if chosen {
        if wall {
            h.hole(b);
            h.fill(b, 0, s.plain, s.magic * a / 255);
            // (a hole is square: what is round of it is made by the page coming back over its corners)
            corners(h, b, under);
        } else {
            h.fill(b, side / 2, mix(PAGE, s.plain, a), 255);
        }
        let d = (side * 2 / 5) & !1;
        h.fill(area(b.x + (side - d) / 2, b.y + (side - d) / 2, d, d), d / 2, PAGE, 255);
    } else {
        let w = (s.width / 190).max(2);
        h.fill(b, side / 2, ink, 255);
        h.fill(area(b.x + w, b.y + w, side - 2 * w, side - 2 * w), side / 2 - w, under, 255);
    }
    let th = h.height(TITLE);
    h.label(b.x + side + pad, r.y + (r.h - th) / 2, TITLE, s.ink, s.ink_alpha[if enabled { PRIMARY } else { DISABLED }], label);
}

/// The four corners of the square `b` outside its circle, filled with `color`.
fn corners(h: &Host, b: Area, color: u32) {
    // (cos and sin of 0, 10, .. 90 degrees, of 1024)
    const ARC: [(i32, i32); 10] = [(1024, 0), (1008, 178), (962, 350), (887, 512), (784, 658), (658, 784), (512, 887), (350, 962), (178, 1008), (0, 1024)];
    let half = b.w * 8;
    let (cx, cy) = (b.x * 16 + half, b.y * 16 + half);
    for (sx, sy) in [(-1, -1), (1, -1), (1, 1), (-1, 1)] {
        let mut pts = [[0i32; 2]; 11];
        pts[0] = [cx + sx * half, cy + sy * half];
        for (i, &(c, sn)) in ARC.iter().enumerate() {
            pts[i + 1] = [cx + sx * half * c / 1024, cy + sy * half * sn / 1024];
        }
        (h.poly)(h.ctx, pts.as_ptr(), pts.len(), color);
    }
}

/// A row with a dropdown: the label at the left, at the right a grey box (pressed as a button is) with what is chosen and an arrow down.
pub extern "C" fn dropdown(h: &Host, s: &Style, r: Area, label: Str, value: Str, enabled: u32, pressed: u32) {
    let enabled = enabled != 0;
    let alpha = s.ink_alpha[if enabled { PRIMARY } else { DISABLED }];
    let pad = (r.h / 5).max(12);
    let (bw, bh) = (r.w * 11 / 20, r.h * 3 / 4);
    let b = area(r.x + r.w - pad - bw, r.y + (r.h - bh) / 2, bw, bh);
    let th = h.height(TITLE);
    h.label(r.x + pad, r.y + (r.h - th) / 2, TITLE, s.ink, alpha, label);
    h.fill(b, 0, if pressed != 0 && enabled { PRESSED } else { CONTROL }, 255);
    let c = bh / 3;
    (h.push_clip)(h.ctx, area(b.x + pad, b.y, b.w - 3 * pad - c, b.h));
    h.label(b.x + pad, b.y + (b.h - th) / 2, TITLE, s.ink, alpha, value);
    (h.pop_clip)(h.ctx);
    // (the arrow: two strokes, in sixteenths of a pixel)
    let (x, y, w) = ((b.x + b.w - pad - c) * 16, (b.y + b.h / 2 - c / 4) * 16, (c / 8).max(3) * 16);
    let ink = mix(CONTROL, s.ink, alpha);
    (h.line)(h.ctx, x, y, x + c * 8, y + c * 8, w, ink);
    (h.line)(h.ctx, x + c * 8, y + c * 8, x + c * 16, y, w, ink);
}

/// A row with a number stepper: the label, and at the right a grey minus, the value (Magic: it is what has been chosen) and a grey plus.
pub extern "C" fn stepper(h: &Host, s: &Style, r: Area, label: Str, value: Str, pressed: u32) {
    let pad = (r.h / 5).max(12);
    let (minus, plus) = stepper_parts(r);
    let th = h.height(TITLE);
    h.label(r.x + pad, r.y + (r.h - th) / 2, TITLE, s.ink, s.ink_alpha[PRIMARY], label);
    for (i, b) in [minus, plus].iter().enumerate() {
        h.fill(*b, 0, if pressed == i as u32 + 1 { PRESSED } else { CONTROL }, 255);
        let (len, t) = (b.w * 2 / 5, (b.w / 14).max(4));
        let (cx, cy) = (b.x + b.w / 2, b.y + b.h / 2);
        h.fill(area(cx - len / 2, cy - t / 2, len, t), 0, s.ink, 255);
        if i == 1 {
            h.fill(area(cx - t / 2, cy - len / 2, t, len), 0, s.ink, 255);
        }
    }
    let m = (h.measure)(h.ctx, LARGE, value);
    let mid = (minus.x + minus.w + plus.x) / 2;
    let color = if s.wallpaper != 0 { Theme::MAGIC_INK } else { s.ink };
    h.label(mid - m.w / 2 - m.x, r.y + (r.h - h.height(LARGE)) / 2, LARGE, color, 255, value);
}

pub extern "C" fn slider(h: &Host, s: &Style, r: Area, value: u32) {
    slider_fine(h, s, r, value.min(100) * 100)
}

/// [`slider`] at `value` of 10 000, for one that moves by itself or under a finger: it goes by the pixel, not by the hundredth.
pub extern "C" fn slider_fine(h: &Host, s: &Style, r: Area, value: u32) {
    let r = slider_area(h, r);
    let th = line_height(r.h);
    let y = r.y + (r.h - th) / 2;
    let tw = (r.h / 3).max(8);
    let fw = (r.w as i64 * value.min(10_000) as i64 / 10_000) as i32;
    let tx = (r.x + fw - tw / 2).clamp(r.x, r.x + r.w - tw);
    let thumb = area(tx, r.y, tw, r.h);
    if s.wallpaper == 0 {
        // (the grey lifted so that a dark one shows on black)
        let c = readable(s.plain);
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
    h.fill(area(r.x, y, tx - r.x, th), 0, s.plain, s.magic);
    h.fill(thumb, 0, s.plain, s.magic);
}

/// A colour lifted toward white until it can be read on black.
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
    // (up and down by a capital's height, not by the ink of these letters: a "p" or a "y" would lift its label above its neighbours'. A label of symbols only
    // is centred as it is drawn, as a calculator's operators are)
    let v = if label.get().chars().any(char::is_alphanumeric) { h.measure(face, Str::new("H")) } else { b };
    h.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - v.h) / 2 - v.y, face, s.ink, s.ink_alpha[PRIMARY], label);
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

/// `s` in `face`, or as much of it as fits in `w` with "..." after it (written into `buf`).
fn cut(h: &Host, face: u32, s: Str, w: i32, buf: &mut [u8; 256]) -> Str {
    if s.len == 0 || h.measure(face, s).w <= w {
        return s;
    }
    let all = s.get();
    // (the longest beginning that fits with the dots: halved down to it, a long text being measured only a few times)
    let mut ends = [0usize; 250];
    let mut n = 0;
    for (i, c) in all.char_indices() {
        let end = i + c.len_utf8();
        if n == ends.len() || end + 3 > buf.len() {
            break;
        }
        ends[n] = end;
        n += 1;
    }
    let (mut low, mut high) = (0, n);
    let put = |k: usize, buf: &mut [u8; 256]| {
        let head = all[..if k == 0 { 0 } else { ends[k - 1] }].trim_end();
        buf[..head.len()].copy_from_slice(head.as_bytes());
        buf[head.len()..head.len() + 3].copy_from_slice(b"...");
        head.len() + 3
    };
    while low < high {
        let mid = (low + high).div_ceil(2);
        let len = put(mid, buf);
        if h.measure(face, Str { ptr: buf.as_ptr(), len }).w <= w {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let len = put(low, buf);
    Str { ptr: buf.as_ptr(), len }
}

/// A row of a settings list: the title, under it the summary if there is one; at its right the value or a switch. Lit while pressed.
pub extern "C" fn row(h: &Host, s: &Style, r: Area, title: Str, summary: Str, value: Str, toggle: u32, enabled: u32, pressed: u32) {
    let pad = (r.h / 5).max(12);
    let sh_h = switch_height(h);
    let at = area(r.x + r.w - pad - 2 * sh_h, r.y + (r.h - sh_h) / 2, 2 * sh_h, sh_h);
    let pressed = pressed != 0;
    if pressed {
        if (toggle == 2 || (toggle == 1 && enabled != 0)) && s.wallpaper != 0 {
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
    let room = (right - vw - r.x - pad).max(0);
    let (mut a, mut b) = ([0u8; 256], [0u8; 256]);
    h.push_clip(area(r.x, r.y, (right - vw - r.x).max(0), r.h));
    h.label(r.x + pad, y, TITLE, s.ink, s.ink_alpha[PRIMARY], cut(h, TITLE, title, room, &mut a));
    if summary.len != 0 {
        h.label(r.x + pad, y + th + gap, BODY, s.ink, s.ink_alpha[DIM], cut(h, BODY, summary, room, &mut b));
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
const FIELD_FOCUSED: u32 = 0x000000;

/// One tab: its name in the middle, bright over a bar of Magic when it is the one that shows (what is chosen is Magic), dim when not.
pub extern "C" fn tab(h: &Host, s: &Style, r: Area, label: Str, chosen: u32) {
    let m = h.measure(LARGE, label);
    // (a name alone, as the pivot of Windows Phone has it: where it stands says which page shows)
    h.label(r.x - m.x, r.y + (r.h - h.height(LARGE)) / 2, LARGE, s.ink, s.ink_alpha[if chosen != 0 { PRIMARY } else { DIM }], label);
}

/// Eight dots round a circle, the one at `phase` brightest and the ones behind it fading.
pub extern "C" fn spinner(h: &Host, s: &Style, r: Area, phase: u32) {
    // (cos and sin of 0, 45, .. 315 degrees, of 1024)
    const ROUND: [(i32, i32); 8] = [(1024, 0), (724, 724), (0, 1024), (-724, 724), (-1024, 0), (-724, -724), (0, -1024), (724, -724)];
    let side = r.w.min(r.h);
    let d = (side / 6).max(4);
    let reach = (side - d) / 2;
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    for (i, &(c, sn)) in ROUND.iter().enumerate() {
        let behind = (phase as usize % 8 + 8 - i) % 8;
        let color = mix(PAGE, s.ink, 255 - behind as u32 * 30);
        h.fill(area(cx + reach * c / 1024 - d / 2, cy + reach * sn / 1024 - d / 2, d, d), d / 2, color, 255);
    }
}

/// The room inside a text field of several lines, all round its text.
pub const TEXT_AREA_PAD: i32 = 24;

/// A text box's body and edge (`w` thick while it is not typed in). Typed in it stays black, and its edge is Magic: the wallpaper, as round a switch that
/// is off. `focused`: bit 0, the edge is Magic; bits 8..16, how much of the grey is still over it (0 to 255: the edge fades from one to the other).
fn field_look(h: &Host, s: &Style, r: Area, focused: u32, w: i32) {
    let (on, grey) = (focused & 1 != 0, (focused >> 8).min(255));
    if !on {
        h.fill(r, 0, FIELD, 255);
        outline(h, r, w, FIELD_BORDER);
    } else if s.wallpaper == 0 {
        h.fill(r, 0, FIELD_FOCUSED, 255);
        outline(h, r, w, mix(s.ink, FIELD_BORDER, grey));
    } else {
        // (the Magic edge is a little thicker than the grey one: what it has more fades from black)
        let e = w.max(7);
        h.hole(r);
        h.fill(r, 0, s.plain, s.magic);
        h.fill(area(r.x + e, r.y + e, (r.w - 2 * e).max(0), (r.h - 2 * e).max(0)), 0, FIELD_FOCUSED, 255);
        if grey != 0 {
            for (inset, thick, color) in [(0, w, FIELD_BORDER), (w, e - w, FIELD)] {
                let a = area(r.x + inset, r.y + inset, r.w - 2 * inset, r.h - 2 * inset);
                for side in [area(a.x, a.y, a.w, thick), area(a.x, a.y + a.h - thick, a.w, thick), area(a.x, a.y + thick, thick, (a.h - 2 * thick).max(0)), area(a.x + a.w - thick, a.y + thick, thick, (a.h - 2 * thick).max(0))] {
                    h.fill(side, 0, color, grey);
                }
            }
        }
    }
}

/// A text field of several lines: as [`field_body`], its border and room not growing with its height.
pub extern "C" fn text_area(h: &Host, s: &Style, r: Area, focused: u32) -> Area {
    field_look(h, s, r, focused, (r.w / 190).max(3));
    area(r.x + TEXT_AREA_PAD, r.y + TEXT_AREA_PAD, (r.w - 2 * TEXT_AREA_PAD).max(0), (r.h - 2 * TEXT_AREA_PAD).max(0))
}

/// A text box: square and black, with a grey border; while typed in, a Magic one.
pub extern "C" fn field_body(h: &Host, s: &Style, r: Area, focused: u32) -> Area {
    field_look(h, s, r, focused, (r.w.max(r.h * 4) / 190).max(3));
    let pad = (r.h / 4).max(12);
    area(r.x + pad, r.y, (r.w - 2 * pad).max(0), r.h)
}

pub extern "C" fn field(h: &Host, s: &Style, r: Area, text: Str, cursor: usize, focused: u32, hint: Str) {
    let inner = field_body(h, s, r, focused);
    let typing = focused != 0;
    let (ink, faint) = (if typing && s.wallpaper != 0 { Theme::MAGIC_INK } else { s.ink }, 0x9A9A9A);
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
        h.fill(area(inner.x - shift + before, r.y + r.h / 5, 3, r.h * 3 / 5), 0, s.ink, 255);
    }
    h.pop_clip();
}

/// A menu's rows, and the room above the first and below the last.
pub const MENU_ITEM_H: i32 = 126;
const MENU_PAD: i32 = 12;
const MENU: u32 = 0x2B2B2B;

fn items<'a>(p: *const Item, n: usize) -> &'a [Item] {
    // SAFETY: the app passes `n` items that live through the call.
    if n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p, n) } }
}

/// Where a menu opens for a press at (x, y): above the finger if it fits, else below it, inside the screen less its bars.
pub extern "C" fn menu_rect(h: &Host, screen: Area, top: i32, bottom: i32, x: i32, y: i32, list: *const Item, n: usize) -> Area {
    let (w, hh) = (screen.w, screen.h);
    let widest = items(list, n).iter().map(|i| h.measure(BODY, i.label).w).max().unwrap_or(0);
    // (as wide as its longest item with the margins, no wider)
    let mw = (widest + 2 * (w / 12)).min(w - 40);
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

/// A menu's picture: a dark grey square with no edge (it stands out from the black page by its grey), its items as written, the pressed one lighter, all of it at `shown` (of 255: it fades in and out).
pub extern "C" fn menu_draw(h: &Host, s: &Style, w: i32, hh: i32, list: *const Item, n: usize, pressed: i32, shown: u32) {
    let k = |a: u32| a * shown.min(255) / 255;
    let all = area(0, 0, w, hh);
    h.fill(all, 0, MENU, k(255));
    for (i, item) in items(list, n).iter().enumerate() {
        let y = MENU_PAD + i as i32 * MENU_ITEM_H;
        if pressed == i as i32 && item.enabled != 0 {
            h.fill(area(0, y, w, MENU_ITEM_H), 0, PRESSED, k(255));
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

/// How thick the line of a slider `h` high is, whichever slider.
fn line_height(h: i32) -> i32 {
    (h * 2 / 5).max(10)
}

/// The slider's own place in the middle of `r`.
fn slider_area(h: &Host, r: Area) -> Area {
    let sh = slider_height(h);
    area(r.x, r.y + (r.h - sh) / 2, r.w, sh)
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
    let w = (r.w as i64 * done.min(1000) as i64 / 1000) as i32;
    if s.wallpaper == 0 {
        h.fill(r, 0, CHROME, 255);
        h.fill(area(r.x, r.y, w, r.h), 0, readable(s.plain), 255);
        return;
    }
    // (the part done is Magic: the page is left open there, with the strong grey tint over what shows)
    let part = area(r.x, r.y, w, r.h);
    h.hole(part);
    h.fill(part, 0, s.plain, s.magic);
    h.fill(area(r.x + w, r.y, r.w - w, r.h), 0, CHROME, 255);
}

/// The symbols of [`Painter::icon`]. Wi-Fi takes how strong the signal is in the next byte (`ICON_WIFI | level << 8`, 1 to 3; 0: all of it).
pub const ICON_WIFI: u32 = 1;
pub const ICON_BLUETOOTH: u32 = 2;
pub const ICON_DISPLAY: u32 = 3;
pub const ICON_LOOK: u32 = 4;
pub const ICON_SOUND: u32 = 5;
pub const ICON_BATTERY: u32 = 6;
pub const ICON_STORAGE: u32 = 7;
pub const ICON_APPS: u32 = 8;
pub const ICON_USER: u32 = 9;
pub const ICON_TIME: u32 = 10;
pub const ICON_ABOUT: u32 = 11;
pub const ICON_LOCK: u32 = 12;
pub const ICON_CHEVRON: u32 = 13;
pub const ICON_CHECK: u32 = 14;
/// In a [`list_row`] only: the title's first letter.
pub const ICON_LETTER: u32 = 15;
/// An aeroplane seen from above (aeroplane mode).
pub const ICON_AIRPLANE: u32 = 16;
/// A ring round a disc (recording).
pub const ICON_RECORD: u32 = 17;
/// Two angle brackets and a slash (developer options).
pub const ICON_CODE: u32 = 18;
/// The symbols of actions.
pub const ICON_ADD: u32 = 19;
pub const ICON_DELETE: u32 = 20;
pub const ICON_SEARCH: u32 = 21;
pub const ICON_SHARE: u32 = 22;
pub const ICON_EDIT: u32 = 23;
pub const ICON_CLOSE: u32 = 24;
pub const ICON_PLAY: u32 = 25;
pub const ICON_DRAG: u32 = 26;

/// The flags of [`list_row`]: an arrow at the right (the row opens something); dimmed (not to be used); a thin line under it; the symbol as it is, with no square under it.
pub const ROW_CHEVRON: u32 = 1;
pub const ROW_DIM: u32 = 2;
pub const ROW_DIVIDER: u32 = 4;
pub const ROW_PLAIN_ICON: u32 = 8;

/// The sine of every 7.5 degrees from 0 to 90, of 1024.
const SINES: [i32; 13] = [0, 134, 265, 392, 512, 623, 724, 812, 887, 946, 989, 1015, 1024];

/// The cosine and sine (of 1024) of `a` steps of 7.5 degrees (48 a turn), from the right going down.
fn turn(a: i32) -> (i32, i32) {
    let sin = |a: i32| match a.rem_euclid(48) {
        a @ 0..=12 => SINES[a as usize],
        a @ 13..=24 => SINES[(24 - a) as usize],
        a @ 25..=36 => -SINES[(a - 24) as usize],
        a => -SINES[(48 - a) as usize],
    };
    (sin(a + 12), sin(a))
}

fn isqrt(v: i64) -> i64 {
    if v <= 0 {
        return 0;
    }
    let mut x = v;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + v / x) / 2;
    }
    x
}

/// A symbol's pen: its coordinates are those of a 24 by 24 grid (in 64ths of a grid step), put on the area's middle square.
struct Pen<'a> {
    h: &'a Host,
    /// The square's corner, in sixteenths of a pixel, and its side in pixels.
    x: i32,
    y: i32,
    side: i32,
    color: u32,
}

/// Grid steps to the pen's 64ths.
const fn g(v: i32) -> i32 {
    v * 64
}

impl Pen<'_> {
    /// A length of the grid (64ths of a step) in sixteenths of a pixel.
    fn len(&self, v: i32) -> i32 {
        (v as i64 * self.side as i64 * 16 / (24 * 64)) as i32
    }
    fn at(&self, x: i32, y: i32) -> [i32; 2] {
        [self.x + self.len(x), self.y + self.len(y)]
    }
    fn poly(&self, pts: &[[i32; 2]]) {
        (self.h.poly)(self.h.ctx, pts.as_ptr(), pts.len(), self.color)
    }
    /// The part of a ring round (cx, cy) between the radii `r0 < r1`, from `a0` to `a1` steps of 7.5 degrees. `r0` 0: a slice of a disc.
    fn ring(&self, cx: i32, cy: i32, r0: i32, r1: i32, a0: i32, a1: i32) {
        let mut pts = [[0i32; 2]; 100];
        let n = (a1 - a0).clamp(1, 48) as usize;
        let c = self.at(cx, cy);
        let (r0, r1) = (self.len(r0), self.len(r1));
        for k in 0..=n {
            let (cos, sin) = turn(a0 + k as i32);
            pts[k] = [c[0] + cos * r1 / 1024, c[1] + sin * r1 / 1024];
            pts[2 * n + 1 - k] = [c[0] + cos * r0 / 1024, c[1] + sin * r0 / 1024];
        }
        // (a whole disc needs no way back through its middle)
        self.poly(&pts[..if r0 == 0 && n == 48 { n } else { 2 * n + 2 }]);
    }
    fn disc(&self, cx: i32, cy: i32, r: i32) {
        self.ring(cx, cy, 0, r, 0, 48);
    }
    /// A line `w` wide with round ends.
    fn stroke(&self, x0: i32, y0: i32, x1: i32, y1: i32, w: i32) {
        let (a, b) = (self.at(x0, y0), self.at(x1, y1));
        let (dx, dy) = ((b[0] - a[0]) as i64, (b[1] - a[1]) as i64);
        let l = isqrt(dx * dx + dy * dy).max(1);
        let hw = self.len(w) as i64 / 2;
        let (nx, ny) = ((-dy * hw / l) as i32, (dx * hw / l) as i32);
        self.poly(&[[a[0] + nx, a[1] + ny], [b[0] + nx, b[1] + ny], [b[0] - nx, b[1] - ny], [a[0] - nx, a[1] - ny]]);
        self.disc(x0, y0, w / 2);
        self.disc(x1, y1, w / 2);
    }
    /// A filled box with corners of radius `r`.
    fn rect(&self, x: i32, y: i32, w: i32, hh: i32, r: i32) {
        if r <= 0 {
            self.poly(&[self.at(x, y), self.at(x + w, y), self.at(x + w, y + hh), self.at(x, y + hh)]);
            return;
        }
        let mut pts = [[0i32; 2]; 28];
        let rr = self.len(r);
        for (q, (cx, cy)) in [(x + w - r, y + hh - r), (x + r, y + hh - r), (x + r, y + r), (x + w - r, y + r)].into_iter().enumerate() {
            let c = self.at(cx, cy);
            for k in 0..=6 {
                let (cos, sin) = turn(q as i32 * 12 + k * 2);
                pts[q * 7 + k as usize] = [c[0] + cos * rr / 1024, c[1] + sin * rr / 1024];
            }
        }
        self.poly(&pts);
    }
    /// The outline of a box, `t` thick, corners of radius `r` outside.
    fn frame(&self, x: i32, y: i32, w: i32, hh: i32, r: i32, t: i32) {
        self.stroke(x + r, y + t / 2, x + w - r, y + t / 2, t);
        self.stroke(x + r, y + hh - t / 2, x + w - r, y + hh - t / 2, t);
        self.stroke(x + t / 2, y + r, x + t / 2, y + hh - r, t);
        self.stroke(x + w - t / 2, y + r, x + w - t / 2, y + hh - r, t);
        for (q, (cx, cy)) in [(x + w - r, y + hh - r), (x + r, y + hh - r), (x + r, y + r), (x + w - r, y + r)].into_iter().enumerate() {
            self.ring(cx, cy, (r - t).max(0), r, q as i32 * 12, q as i32 * 12 + 12);
        }
    }
}

/// A symbol, drawn in `color` in the middle square of `r`. Thin shapes on a 24 by 24 grid, two steps thick.
pub extern "C" fn icon(h: &Host, _s: &Style, r: Area, which: u32, color: u32) {
    let side = r.w.min(r.h);
    if side <= 0 {
        return;
    }
    let p = Pen { h, x: (r.x + (r.w - side) / 2) * 16, y: (r.y + (r.h - side) / 2) * 16, side, color };
    // (what is weaker than the signal: a third as strong)
    let faint = Pen { color: mix(PAGE, color, 80), ..Pen { h, x: p.x, y: p.y, side, color } };
    let t = g(2);
    match which & 0xFF {
        ICON_WIFI => {
            let level = (which >> 8) & 0xFF;
            let pen = |k: u32| if level == 0 || level >= k { &p } else { &faint };
            pen(1).disc(g(12), g(19), g(2));
            pen(1).ring(g(12), g(19), g(5), g(7), 30, 42);
            pen(2).ring(g(12), g(19), g(10), g(12), 30, 42);
            pen(3).ring(g(12), g(19), g(15), g(17), 30, 42);
        }
        ICON_BLUETOOTH => {
            p.stroke(g(12), g(3), g(12), g(21), t);
            p.stroke(g(12), g(3), g(17), g(8), t);
            p.stroke(g(17), g(8), g(7), g(16), t);
            p.stroke(g(12), g(21), g(17), g(16), t);
            p.stroke(g(17), g(16), g(7), g(8), t);
        }
        ICON_DISPLAY => {
            p.disc(g(12), g(12), g(4));
            for k in 0..8 {
                let (c, s) = turn(k * 6);
                p.stroke(g(12) + c * 7 / 16, g(12) + s * 7 / 16, g(12) + c * 10 / 16, g(12) + s * 10 / 16, t);
            }
        }
        ICON_LOOK => {
            // a drop of paint: a disc with a point above it
            p.ring(g(12), g(14), 0, g(7), 46, 74);
            p.poly(&[p.at(g(12), g(2)), p.at(g(12) + 7 * 62, g(14) - 7 * 17), p.at(g(12), g(14)), p.at(g(12) - 7 * 62, g(14) - 7 * 17)]);
        }
        ICON_SOUND => {
            p.rect(g(3), g(9), g(5), g(6), g(1));
            p.poly(&[p.at(g(7), g(9)), p.at(g(12), g(4)), p.at(g(12), g(20)), p.at(g(7), g(15))]);
            p.ring(g(12), g(12), g(3), g(5), -6, 6);
            p.ring(g(12), g(12), g(7), g(9), -6, 6);
        }
        ICON_BATTERY => {
            p.frame(g(2), g(7), g(18), g(10), g(2), t);
            p.rect(g(20), g(10), g(2), g(4), 32);
            p.rect(g(5), g(10), g(9), g(4), 0);
        }
        ICON_STORAGE => {
            p.frame(g(3), g(5), g(18), g(14), g(2), t);
            p.stroke(g(4), g(13), g(20), g(13), t);
            p.disc(g(17), g(16), 80);
        }
        ICON_APPS => {
            for (x, y) in [(3, 3), (13, 3), (3, 13), (13, 13)] {
                p.rect(g(x), g(y), g(8), g(8), g(1));
            }
        }
        ICON_USER => {
            p.disc(g(12), g(8), g(4));
            p.ring(g(12), g(21), 0, g(8), 24, 48);
        }
        ICON_TIME => {
            p.ring(g(12), g(12), g(8), g(10), 0, 48);
            p.stroke(g(12), g(12), g(12), g(7), t);
            p.stroke(g(12), g(12), g(16), g(14), t);
        }
        ICON_ABOUT => {
            p.ring(g(12), g(12), g(8), g(10), 0, 48);
            p.disc(g(12), g(8), 80);
            p.stroke(g(12), g(11), g(12), g(16), t);
        }
        ICON_LOCK => {
            p.rect(g(5), g(11), g(14), g(10), g(2));
            p.ring(g(12), g(11), g(3), g(5), 24, 48);
            p.stroke(g(8), g(9), g(8), g(11), t);
            p.stroke(g(16), g(9), g(16), g(11), t);
        }
        ICON_CHEVRON => {
            p.stroke(g(9), g(5), g(16), g(12), t);
            p.stroke(g(16), g(12), g(9), g(19), t);
        }
        ICON_CHECK => {
            p.stroke(g(4), g(12), g(10), g(18), t);
            p.stroke(g(10), g(18), g(20), g(6), t);
        }
        ICON_AIRPLANE => {
            p.stroke(g(12), g(4), g(12), g(20), g(3));
            for m in [-1, 1] {
                p.poly(&[p.at(g(12), g(8)), p.at(g(12 + 10 * m), g(14)), p.at(g(12 + 10 * m), g(16)), p.at(g(12), g(14))]);
                p.poly(&[p.at(g(12), g(17)), p.at(g(12 + 5 * m), g(20)), p.at(g(12 + 5 * m), g(22)), p.at(g(12), g(20))]);
            }
        }
        ICON_CODE => {
            for (x, m) in [(3, 1), (21, -1)] {
                p.stroke(g(x), g(12), g(x + 5 * m), g(7), t);
                p.stroke(g(x), g(12), g(x + 5 * m), g(17), t);
            }
            p.stroke(g(14), g(5), g(10), g(19), t);
        }
        ICON_ADD => {
            p.stroke(g(12), g(5), g(12), g(19), t);
            p.stroke(g(5), g(12), g(19), g(12), t);
        }
        ICON_DELETE => {
            // (a bin: its lid with a handle, and the can with two ribs)
            p.stroke(g(4), g(6), g(20), g(6), t);
            p.stroke(g(9), g(3), g(15), g(3), t);
            p.stroke(g(6), g(8), g(7), g(21), t);
            p.stroke(g(18), g(8), g(17), g(21), t);
            p.stroke(g(7), g(21), g(17), g(21), t);
            p.stroke(g(10), g(10), g(10), g(17), t);
            p.stroke(g(14), g(10), g(14), g(17), t);
        }
        ICON_SEARCH => {
            p.ring(g(10), g(10), g(5), g(7), 0, 48);
            p.stroke(g(15), g(15), g(21), g(21), t);
        }
        ICON_SHARE => {
            p.stroke(g(6), g(12), g(18), g(5), t);
            p.stroke(g(6), g(12), g(18), g(19), t);
            p.disc(g(6), g(12), g(3));
            p.disc(g(18), g(5), g(3));
            p.disc(g(18), g(19), g(3));
        }
        ICON_EDIT => {
            // (a pencil from the bottom left to the top right, its point drawn to)
            p.stroke(g(15), g(4), g(20), g(9), t);
            p.stroke(g(15), g(4), g(5), g(14), t);
            p.stroke(g(20), g(9), g(10), g(19), t);
            p.stroke(g(5), g(14), g(3), g(21), t);
            p.stroke(g(10), g(19), g(3), g(21), t);
        }
        ICON_CLOSE => {
            p.stroke(g(6), g(6), g(18), g(18), t);
            p.stroke(g(18), g(6), g(6), g(18), t);
        }
        ICON_DRAG => {
            let (x, w, t) = (r.x + (r.w - side) / 2 + side / 8, side * 3 / 4, (side / 10).max(3));
            for k in [1, 2, 3] {
                h.fill(area(x, r.y + (r.h - side) / 2 + side * k / 4 - t / 2, w, t), 0, color, 255);
            }
        }
        ICON_PLAY => p.poly(&[p.at(g(7), g(4)), p.at(g(20), g(12)), p.at(g(7), g(20))]),
        ICON_RECORD => {
            p.ring(g(12), g(12), g(8), g(10), 0, 48);
            p.disc(g(12), g(12), g(5));
        }
        _ => {}
    }
}

/// `color` over the page all round `hole` inside `r` (a hole shows the wallpaper: nothing may be drawn over it).
fn fill_round_hole(h: &Host, r: Area, hole: Area, color: u32) {
    h.fill(area(r.x, r.y, r.w, hole.y - r.y), 0, color, 255);
    h.fill(area(r.x, hole.y + hole.h, r.w, r.y + r.h - hole.y - hole.h), 0, color, 255);
    h.fill(area(r.x, hole.y, hole.x - r.x, hole.h), 0, color, 255);
    h.fill(area(hole.x + hole.w, hole.y, r.x + r.w - hole.x - hole.w, hole.h), 0, color, 255);
}

/// A row of a list: at its left a symbol on a small square of Magic (as Start's tiles are; `icon` 0: none, and the text starts where a plain row's does), then
/// the title and under it the summary; at its right the value and, with [`ROW_CHEVRON`], an arrow. Lit while pressed.
pub extern "C" fn list_row(h: &Host, s: &Style, r: Area, icon_id: u32, title: Str, summary: Str, value: Str, flags: u32, pressed: u32) {
    // (the room at the sides and the symbol's size go by a whole row's height, whatever this one's: a low row's text starts where a high one's does)
    let full = row_height(h);
    let pad = (full / 5).max(12);
    let side = (full * 11 / 20).min(r.h);
    let plain = flags & ROW_PLAIN_ICON != 0;
    let sq = area(r.x + pad, r.y + (r.h - side) / 2, side, side);
    let holed = icon_id != 0 && !plain && s.wallpaper != 0;
    if pressed != 0 {
        if holed {
            fill_round_hole(h, r, sq, CONTROL);
        } else {
            h.fill(r, 0, CONTROL, 255);
        }
    }
    let dim = flags & ROW_DIM != 0;
    let strength = |k: usize| s.ink_alpha[if dim { DISABLED } else { k }];
    let mut x = r.x + pad;
    if icon_id != 0 {
        if !plain {
            // (the symbol's square is Magic: it is no button)
            if s.wallpaper != 0 {
                h.hole(sq);
                h.fill(sq, 0, s.plain, s.magic);
            } else {
                h.fill(sq, 0, s.plain, 255);
            }
        }
        let ink = mix(PAGE, s.ink, strength(PRIMARY));
        if icon_id & 0xFF == ICON_LETTER {
            // (the first letter, as Start's tiles have it)
            let t = title.get();
            let n = t.chars().next().map_or(0, |c| c.len_utf8());
            let mut buf = [0u8; 8];
            let mut len = 0;
            for c in t[..n].chars().flat_map(|c| c.to_uppercase()) {
                if len + c.len_utf8() <= buf.len() {
                    len += c.encode_utf8(&mut buf[len..]).len();
                }
            }
            let letter = Str { ptr: buf.as_ptr(), len };
            let b = h.measure(TITLE, letter);
            h.label(sq.x + (sq.w - b.w) / 2 - b.x, sq.y + (sq.h - b.h) / 2 - b.y, TITLE, s.ink, strength(PRIMARY), letter);
        } else {
            let inset = if plain { side / 8 } else { side / 5 };
            icon(h, s, area(sq.x + inset, sq.y + inset, side - 2 * inset, side - 2 * inset), icon_id, ink);
        }
        x = sq.x + side + pad;
    }
    let (th, sh) = (h.height(TITLE), h.height(BODY));
    let gap = 8;
    let y = if summary.len == 0 { r.y + (r.h - th) / 2 } else { r.y + (r.h - th - gap - sh) / 2 };
    let mut right = r.x + r.w - pad;
    if flags & ROW_CHEVRON != 0 {
        let c = th * 3 / 4;
        icon(h, s, area(right - c, r.y + (r.h - c) / 2, c, c), ICON_CHEVRON, mix(PAGE, s.ink, s.ink_alpha[if dim { DISABLED } else { DIM }]));
        right -= c + pad / 2;
    }
    let vw = if value.len != 0 { h.measure(BODY, value).w + pad } else { 0 };
    let room = (right - vw - x).max(0);
    let (mut a, mut b) = ([0u8; 256], [0u8; 256]);
    h.push_clip(area(x, r.y, room, r.h));
    h.label(x, y, TITLE, s.ink, strength(PRIMARY), cut(h, TITLE, title, room, &mut a));
    if summary.len != 0 {
        h.label(x, y + th + gap, BODY, s.ink, strength(DIM), cut(h, BODY, summary, room, &mut b));
    }
    h.pop_clip();
    if value.len != 0 {
        h.label(right - h.measure(BODY, value).w, r.y + (r.h - sh) / 2, BODY, s.ink, strength(SECONDARY), value);
    }
    if flags & ROW_DIVIDER != 0 {
        h.fill(area(x, r.y + r.h - 2, r.x + r.w - x, 2), 0, CHROME, 255);
    }
}

/// A group's heading in a list: small, and Magic where the page lies over the wallpaper (the wallpaper shows through its letters).
pub extern "C" fn heading(h: &Host, s: &Style, x: i32, y: i32, text: Str) -> i32 {
    let color = if s.wallpaper != 0 { Theme::MAGIC_INK } else { s.ink };
    h.label(x, y, BODY, color, 255, text);
    h.height(BODY)
}

/// The figure a page is about (a charge, a time, what is used), as large as text gets, and a line under it saying what it is.
pub extern "C" fn hero(h: &Host, s: &Style, x: i32, y: i32, figure: Str, caption: Str) -> i32 {
    let fh = h.height(DISPLAY);
    h.label(x, y, DISPLAY, s.ink, s.ink_alpha[PRIMARY], figure);
    if caption.len == 0 {
        return fh;
    }
    h.label(x, y + fh + 12, BODY, s.ink, s.ink_alpha[SECONDARY], caption);
    fh + 12 + h.height(BODY)
}
