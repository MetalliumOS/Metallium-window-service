//! What the toolkit's controls look like, behind a C table: a **toolkit image** (`os/src/bin/uikit.rs`, the `uikit` package) that the program manager loads into every
//! application, so that a new look reaches apps that were not built again. An app without the image draws with its own built-in copy of the same functions.
//!
//! The painters keep nothing and allocate nothing: they are given the look and draw through the app's callbacks ([`Host`]). Everything that crosses is `repr(C)`: the
//! image and the app may be built apart. Change [`VERSION`] when a layout or a meaning here changes; a new control is a new field at the end of [`Painter`].
use core::ffi::c_void;

pub const MAGIC: u64 = u64::from_le_bytes(*b"MTLUIKIT");
pub const VERSION: u64 = 1;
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
}

/// The look, and what lies under the control.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Style {
    pub accent: u32,
    pub ink: u32,
    pub tile_alpha: u32,
    /// The strength of what cannot be used now (of 255).
    pub disabled: u32,
    /// The window lies over the wallpaper (an app's): the accent is a hole in the page.
    pub wallpaper: u32,
    /// What lies round a switch (the page, or a pressed row).
    pub ground: u32,
    /// The window's width (how thick outlines are).
    pub width: i32,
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
    pub tile: extern "C" fn(&Host, &Style, Area, tone: u32, pressed: u32),
    pub switch: extern "C" fn(&Host, &Style, Area, on: u32, enabled: u32),
    pub slider: extern "C" fn(&Host, &Style, Area, value: u32),
}

/// The painters as built into this program.
pub const BUILT_IN: Painter = Painter { magic: MAGIC, version: VERSION, tile, switch, slider };

impl Host {
    fn fill(&self, r: Area, radius: i32, color: u32, alpha: u32) {
        (self.fill)(self.ctx, r, radius, color, alpha)
    }
    fn hole(&self, r: Area) {
        (self.hole)(self.ctx, r)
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
    let (on, a) = (on != 0, if enabled != 0 { 255 } else { s.disabled });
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
