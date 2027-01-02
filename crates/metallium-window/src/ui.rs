//! The MetalliumOS look, for apps (`metallium_window::ui`), in the manner of Windows 10 Mobile's dark theme: a black page ([`PAGE`]), white text in a few strengths
//! ([`Ink`]), square grey buttons that go lighter when pressed, pill switches, thin sliders, bordered text boxes, Magic (the wallpaper showing through) for what is on.
//!
//! The look is the system's, not the app's: the window service keeps it ([`Theme`], `op::THEME`) and every app draws with a [`Frame`], which
//! has the look of the moment. When the look changes, the app is told (a CONFIGURE) and draws again with the new one: no app has the design's values in its code. The
//! bars of the shell lie over the window's top and bottom: [`Frame::safe`] is the rest, and [`Frame::content`] that less the screens' side margin.
use crate::paint;
use core::cell::Cell;
use core::ffi::c_void;
use metallium_draw::{CommandList, FaceId, Measure};
/// Rectangles are what every control is placed with; re-exported so an app needs no drawing crate of its own.
pub use metallium_draw::Rect;
use metallium_draw_soft::SoftMeasure;
pub use crate::scroll::{Scroll, Touch};
pub use metallium_window_proto::Theme;
use metallium_window_proto::{GlassSpec, ShadowSpec};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use metallium_window_proto::Phase;

mod lists;
mod nav;
pub use lists::*;
pub use nav::*;

/// An app's page: black, as 8.1's dark theme.
pub const PAGE: u32 = 0x000000;
/// What lies on the page a step above it: a card, a menu, a control's body at rest.
pub const CHROME: u32 = 0x1F1F1F;
/// A control's body (a key, a tile), a little lighter than [`CHROME`].
pub const CONTROL: u32 = 0x333333;
/// The track of a slider or a switch that is off.
pub const TRACK: u32 = 0x4D4D4D;
/// A control's body while pressed.
pub const PRESSED: u32 = 0x666666;
/// A text box: dark with a grey border and white text at rest; while typed in, white with a grey edge and black text.
pub const FIELD: u32 = 0x000000;
pub const FIELD_BORDER: u32 = 0x7A7A7A;
pub const FIELD_FOCUSED: u32 = 0x000000;
/// What an empty text box says in it. (It, and what is typed, are Magic in the box typed in: [`Frame::field_frame`].)
pub const FIELD_HINT: u32 = 0x9A9A9A;
/// A menu's body (it has no edge).
pub const MENU: u32 = 0x2B2B2B;

/// How thick the outline of a text box or a switch is on a screen `w` wide (2 of 360).
pub fn stroke_w(w: i32) -> i32 {
    (w / 190).max(2)
}

/// An outline `w` pixels wide just inside `r` (square), in `color` at `alpha`; the inside left as it is.
pub fn outline(l: &mut CommandList, r: Rect, w: i32, color: u32, alpha: u32) {
    let _ = l.fill_round(Rect::new(r.x, r.y, r.w, w), 0, color, alpha);
    let _ = l.fill_round(Rect::new(r.x, r.y + r.h - w, r.w, w), 0, color, alpha);
    let _ = l.fill_round(Rect::new(r.x, r.y + w, w, (r.h - 2 * w).max(0)), 0, color, alpha);
    let _ = l.fill_round(Rect::new(r.x + r.w - w, r.y + w, w, (r.h - 2 * w).max(0)), 0, color, alpha);
}

/// The shadow under a panel that floats (a folder, a menu): light from the top left.
pub fn panel_shadow() -> ShadowSpec {
    ShadowSpec { spread: 34, alpha: 56, dx: 22, dy: 28 }
}

/// How strong text is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ink {
    /// Titles, values, what the screen is about.
    Primary,
    /// Text under a title (a notification's body).
    Secondary,
    /// A hint, a label of a value, "Nothing new".
    Dim,
    /// What cannot be used now.
    Disabled,
}

impl Ink {
    /// Its strength in the look `t`.
    pub fn alpha(self, t: &Theme) -> u32 {
        t.ink_alpha[self as usize] as u32
    }
}

/// The colour of a control.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    /// At rest.
    Control,
    /// On, or the one action that matters most on a screen.
    Accent,
    /// Quieter than a control (a card, a secondary action).
    Card,
}

impl Tone {
    /// Its colour in the look `t`.
    pub fn color(self, t: &Theme) -> u32 {
        match self {
            Tone::Control => CONTROL,
            Tone::Accent => Theme::PLAIN,
            Tone::Card => CHROME,
        }
    }
    /// How solid it is drawn (of 255): solid, all of them.
    pub fn alpha(self, _t: &Theme) -> u32 {
        255
    }
}

/// `t` (of 255) of `b` over `a`.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 0xFF) * (255 - t.min(255)) + ((b >> s) & 0xFF) * t.min(255)) / 255 << s;
    ch(16) | ch(8) | ch(0)
}

/// A filled polygon with its corners in whole pixels (the list keeps polygons in sixteenths of a pixel, for smooth edges). Polygons are glyph shapes: see [`glyph_dot`].
/// The value (0 to 100) of a slider drawn in `r` ([`Frame::slider`]) that a finger at `x` sets.
pub fn slider_value(r: Rect, x: i32) -> u8 {
    ((x - r.x) * 100 / r.w.max(1)).clamp(0, 100) as u8
}

/// [`slider_value`] to the ten thousandth, for a [`Frame::slider_fine`].
pub fn slider_value_fine(r: Rect, x: i32) -> u16 {
    ((x - r.x) as i64 * 10_000 / r.w.max(1) as i64).clamp(0, 10_000) as u16
}

/// [`Frame::slider_height`] without a frame: for where a finger is looked for.
pub fn slider_height() -> i32 {
    let style = style(&Theme::default(), (0, 0), false);
    asked(|p, h| (p.metric)(h, &style, paint::SLIDER_HEIGHT))
}

pub fn polygon(l: &mut CommandList, px: &[(i32, i32)], color: u32, alpha: u32) {
    let mut pts = alloc::vec::Vec::with_capacity(px.len());
    pts.extend(px.iter().map(|&(x, y)| (x * 16, y * 16)));
    let _ = l.poly(&pts, color, alpha);
}

/// A circle's points every 22.5 degrees, from the right going down (thousandths).
const CIRCLE: [(i32, i32); 16] = [(1000, 0), (924, 383), (707, 707), (383, 924), (0, 1000), (-383, 924), (-707, 707), (-924, 383), (-1000, 0), (-924, -383), (-707, -707), (-383, -924), (0, -1000), (383, -924), (707, -707), (924, -383)];

/// A glyph's dot: a disc of radius `r` (pixels) at (cx, cy). Glyph shapes (the symbols the typeface lacks: ×, ÷, −, ⌫) are polygons: the window service treats them as
/// text (a recents card fades them with the text).
pub fn glyph_dot(l: &mut CommandList, cx: i32, cy: i32, r: i32, color: u32, alpha: u32) {
    let pts: alloc::vec::Vec<(i32, i32)> = CIRCLE.iter().map(|&(c, s)| (cx * 16 + c * r * 16 / 1000, cy * 16 + s * r * 16 / 1000)).collect();
    let _ = l.poly(&pts, color, alpha);
}

/// A glyph's stroke: a bar with round ends filling `r` (along its longer side), as a polygon (see [`glyph_dot`]).
pub fn glyph_bar(l: &mut CommandList, r: Rect, color: u32, alpha: u32) {
    let flat = r.w >= r.h;
    let rad = r.w.min(r.h) * 8; // (half the short side, in sixteenths)
    let (cx, cy) = (r.x * 16 + r.w * 8, r.y * 16 + r.h * 8);
    let half = if flat { r.w * 8 - rad } else { r.h * 8 - rad };
    // the two round ends: one centre `half` before the middle, one after; each end is the half circle facing away from the other
    let (a, b) = if flat { ((cx - half, cy), (cx + half, cy)) } else { ((cx, cy - half), (cx, cy + half)) };
    let start = if flat { 4 } else { 8 };
    let mut pts = alloc::vec::Vec::with_capacity(18);
    for k in 0..=8 {
        let (c, s) = CIRCLE[(start + k) % 16];
        pts.push((a.0 + c * rad / 1000, a.1 + s * rad / 1000));
    }
    for k in 0..=8 {
        let (c, s) = CIRCLE[(start + 8 + k) % 16];
        pts.push((b.0 + c * rad / 1000, b.1 + s * rad / 1000));
    }
    let _ = l.poly(&pts, color, alpha);
}

/// The box a label of `s` in `face` drawn at (0, 0) covers (its `x`, `y`: where it starts from the place given): to centre or align text exactly.
pub fn bounds(face: FaceId, s: &str) -> Rect {
    SoftMeasure.label_bounds(face, 0, 0, s)
}

/// A label of `s` in `face` in the middle of `r`, in `color` at `alpha`, placed as a button's is: up and down by a capital's height, so that labels side by side
/// share a line whatever letters they have (one of symbols only is centred as it is drawn).
pub fn label_centred(l: &mut CommandList, r: Rect, face: FaceId, color: u32, alpha: u32, s: &str) {
    let b = bounds(face, s);
    let v = if s.chars().any(char::is_alphanumeric) { bounds(face, "H") } else { b };
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - v.h) / 2 - v.y, face, color, alpha, s);
}

/// A label of `s` in `face` starting at `x`, in the middle of `r` from top to bottom (a field's text).
pub fn label_mid(l: &mut CommandList, x: i32, r: Rect, face: FaceId, color: u32, alpha: u32, s: &str) {
    let b = bounds(face, s);
    let _ = l.label(x - b.x, r.y + (r.h - b.h) / 2 - b.y, face, color, alpha, s);
}

/// How wide and high `s` is in `face` (what a label of it covers).
pub fn measure(face: FaceId, s: &str) -> (i32, i32) {
    let b = SoftMeasure.label_bounds(face, 0, 0, s);
    (b.w, b.h)
}

/// A dot for a character of a hidden text, in the square `d`: drawn as a symbol, so that in Magic it shows the wallpaper as letters do.
pub fn field_dot(l: &mut CommandList, d: Rect, ink: u32) {
    glyph_dot(l, d.x + d.w / 2, d.y + d.h / 2, d.w / 2, ink, 255);
}

/// A text box's cursor, `high` from (x, y), in the text's `ink`.
pub fn field_cursor(l: &mut CommandList, x: i32, y: i32, high: i32, ink: u32) {
    polygon(l, &[(x, y), (x + 4, y), (x + 4, y + high), (x, y + high)], ink, 255);
}

/// The look as the painters take it, for a window of `size`.
fn style(t: &Theme, size: (i32, i32), wallpaper: bool) -> paint::Style {
    paint::Style { plain: Theme::PLAIN, ink: t.ink, magic: Theme::MAGIC_MARK as u32, ink_alpha: t.ink_alpha.map(|a| a as u32), wallpaper: wallpaper as u32, width: size.0, height: size.1 }
}

/// Run a painter with `list` and `holes` as what it draws into (`visible`: what of its holes counts).
fn painted<R>(list: &mut CommandList, holes: &mut Vec<Rect>, visible: Rect, f: impl FnOnce(&paint::Painter, &paint::Host) -> R) -> R {
    let mut canvas = Canvas { visible, list, holes };
    let host = paint::Host { ctx: (&mut canvas as *mut Canvas).cast(), fill: host_fill, line: host_line, poly: host_poly, hole: host_hole, label: host_label, measure: host_measure, push_clip: host_push_clip, pop_clip: host_pop_clip };
    f(paint::current(), &host)
}

/// A painter that only measures.
fn asked<R>(f: impl FnOnce(&paint::Painter, &paint::Host) -> R) -> R {
    painted(&mut CommandList::new(), &mut Vec::new(), Rect::default(), f)
}

/// The toolkit's symbols ([`Frame::icon`], [`Frame::list_row`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Wi-Fi, with how strong the signal is (1 to 3; 0: all of it).
    Wifi(u8),
    Bluetooth,
    Display,
    Look,
    Sound,
    Battery,
    Storage,
    Apps,
    User,
    Time,
    About,
    Lock,
    Chevron,
    Check,
    Airplane,
    Record,
    Code,
    Add,
    Delete,
    Search,
    Share,
    Edit,
    Close,
    Play,
    /// Three lines: what a row is dragged by.
    Drag,
    /// The row's title's first letter (in a [`Frame::list_row`]).
    Letter,
}

impl Icon {
    fn number(self) -> u32 {
        match self {
            Icon::Wifi(level) => paint::ICON_WIFI | (level as u32) << 8,
            Icon::Bluetooth => paint::ICON_BLUETOOTH,
            Icon::Display => paint::ICON_DISPLAY,
            Icon::Look => paint::ICON_LOOK,
            Icon::Sound => paint::ICON_SOUND,
            Icon::Battery => paint::ICON_BATTERY,
            Icon::Storage => paint::ICON_STORAGE,
            Icon::Apps => paint::ICON_APPS,
            Icon::User => paint::ICON_USER,
            Icon::Time => paint::ICON_TIME,
            Icon::About => paint::ICON_ABOUT,
            Icon::Lock => paint::ICON_LOCK,
            Icon::Chevron => paint::ICON_CHEVRON,
            Icon::Check => paint::ICON_CHECK,
            Icon::Airplane => paint::ICON_AIRPLANE,
            Icon::Record => paint::ICON_RECORD,
            Icon::Code => paint::ICON_CODE,
            Icon::Add => paint::ICON_ADD,
            Icon::Delete => paint::ICON_DELETE,
            Icon::Search => paint::ICON_SEARCH,
            Icon::Share => paint::ICON_SHARE,
            Icon::Edit => paint::ICON_EDIT,
            Icon::Close => paint::ICON_CLOSE,
            Icon::Play => paint::ICON_PLAY,
            Icon::Drag => paint::ICON_DRAG,
            Icon::Letter => paint::ICON_LETTER,
        }
    }
}

/// Where a stepper in the row `r` has its minus and its plus.
pub fn stepper_parts(r: Rect) -> (Rect, Rect) {
    let (m, p) = paint::stepper_parts(area(r));
    (Rect::new(m.x, m.y, m.w, m.h), Rect::new(p.x, p.y, p.w, p.h))
}

/// A finger on a stepper's minus or plus: a tap steps once; held, it steps again and again. The app says when it goes down ([`press`](Stepper::press)),
/// comes up ([`release`](Stepper::release)) or scrolls the page instead ([`cancel`](Stepper::cancel)), and asks [`tick`](Stepper::tick) while it is held
/// ([`View::animating`](crate::os::app::View::animating)). Each answers with the step to take: -1, 0 or 1.
#[derive(Clone, Copy, Default, Debug)]
pub struct Stepper {
    held: i32,
    next: u64,
    repeated: bool,
}

impl Stepper {
    /// How long a finger is held before it repeats, and how often then (ticks of 10 ms).
    const DELAY: u64 = 40;
    const EVERY: u64 = 10;

    /// A finger went down at (x, y) of a stepper in the row `r`. Whether it is on a button of it.
    pub fn press(&mut self, r: Rect, x: i32, y: i32, now: u64) -> bool {
        let (minus, plus) = stepper_parts(r);
        *self = Stepper { held: if minus.contains(x, y) { -1 } else { plus.contains(x, y) as i32 }, next: now + Self::DELAY, repeated: false };
        self.held != 0
    }

    /// Which button is held (for [`Frame::stepper`]).
    pub fn held(&self) -> i32 {
        self.held
    }

    pub fn tick(&mut self, now: u64) -> i32 {
        if self.held == 0 || now < self.next {
            return 0;
        }
        self.next = now + Self::EVERY;
        self.repeated = true;
        self.held
    }

    pub fn release(&mut self) -> i32 {
        let step = if self.repeated { 0 } else { self.held };
        self.held = 0;
        step
    }

    pub fn cancel(&mut self) {
        self.held = 0;
    }
}

/// How a [`Frame::list_row`] looks: an arrow at its right, dimmed, a line under it, its symbol with no square.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowLook {
    pub chevron: bool,
    pub dim: bool,
    pub divider: bool,
    pub plain: bool,
}

/// What an app draws for one picture of its window: its size, where the shell's bars are, the system's look, and the drawing.
pub struct Frame {
    list: CommandList,
    size: (i32, i32),
    insets: (i32, i32),
    theme: Theme,
    /// A text field drawn into this frame is being typed in (the app wants the keyboard): which kind, and how often its cursor was put somewhere.
    input: Option<(InputKind, u16)>,
    /// The tick it is drawn at (10 ms; what scrolling moves by).
    now: u64,
    /// Parts that scroll are drawn apart, each as a layer the window service moves ([`scrolled`](Self::scrolled)), and what they are.
    layered: bool,
    subs: Vec<Scrolled>,
    /// Parts that scroll drawn so far in this frame.
    parts_seen: u32,
    /// While a tab's page is drawn ([`pivot`](Self::pivot)): where the pages are, and how far this one is from its place.
    slide: Option<(Rect, i32)>,
    /// The rows of the dropdowns drawn, on the window: a list asked for drops from the one that was tapped.
    drops: Vec<Rect>,
    /// Where the controls drawn that a finger moves sideways are (sliders, strips, swipe rows, ...): a tab's page is not dragged from there.
    sideways: Vec<Rect>,
    /// A tab's page that is not the showing one is being drawn: only the pieces on the screen's height, none above or below them ([`Frame::pivot`]).
    on_screen_only: bool,
    /// The tabs' pages are on their way ([`Frame::pivot`]): no piece is added that does not show.
    moving_pages: bool,
    /// Something drawn is on its way to how it looks (a text box's edge): draw again next tick.
    fading: bool,
    /// While a part that scrolls is drawn: what of the frame is drawn ([`visible`](Self::visible)).
    visible: Option<Rect>,
    /// Places the page is not to cover ([`see_through`](Self::see_through)).
    holes: Vec<Rect>,
    /// The parts that scroll and are not at their top: where they are (a pull down in one scrolls it, and does not refresh).
    scrolled_down: Vec<Rect>,
    /// A picture of the app's own shows through it (`see_through`: a viewfinder, a video).
    shows: bool,
    /// Where what is under the page's title begins, down the window.
    body: Option<i32>,
    /// The wallpaper is what lies under the page ([`over_wallpaper`](Self::over_wallpaper)).
    wallpaper: bool,
    /// The holes of the pieces of parts that scroll, by their keys, as drawn last ([`remembering`](Self::remembering)): their pages are laid before they are drawn.
    known: Vec<(u32, bool, Vec<Rect>)>,
}

/// What the painters' calls draw into (the `ctx` of their [`paint::Host`]).
struct Canvas<'a> {
    visible: Rect,
    list: &'a mut CommandList,
    holes: &'a mut Vec<Rect>,
}

fn tone_of(t: Tone) -> u32 {
    match t {
        Tone::Control => paint::TONE_CONTROL,
        Tone::Accent => paint::TONE_ACCENT,
        Tone::Card => paint::TONE_CARD,
    }
}

fn face_of(n: u32) -> FaceId {
    match n {
        paint::CAPTION => FaceId::Caption,
        paint::BODY => FaceId::Body,
        paint::TITLE => FaceId::Title,
        paint::LARGE => FaceId::Large,
        paint::DISPLAY => FaceId::Display,
        _ => FaceId::Mono,
    }
}

/// SAFETY: `s` was made from a `&str` that lives through the painter's call (or by the painter, of whole characters).
#[allow(unsafe_code)]
unsafe fn text_of<'a>(s: paint::Str) -> &'a str {
    unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(s.ptr, s.len)) }
}

#[allow(unsafe_code)]
extern "C" fn host_label(ctx: *mut c_void, x: i32, y: i32, face: u32, color: u32, alpha: u32, s: paint::Str) {
    // SAFETY: see `canvas` and `text_of`.
    let (c, s) = unsafe { (canvas(ctx), text_of(s)) };
    // (Magic letters cut the page: a part that scrolls has to bring its own page for that, which an empty hole asks for)
    if color == Theme::MAGIC_INK {
        c.holes.push(Rect::default());
    }
    let _ = c.list.label(x, y, face_of(face), color, alpha, s);
}

#[allow(unsafe_code)]
extern "C" fn host_measure(_ctx: *mut c_void, face: u32, s: paint::Str) -> paint::Area {
    // SAFETY: see `text_of`.
    let s = unsafe { text_of(s) };
    area(bounds(face_of(face), s))
}

#[allow(unsafe_code)]
extern "C" fn host_push_clip(ctx: *mut c_void, r: paint::Area) {
    // SAFETY: see `canvas`.
    let c = unsafe { canvas(ctx) };
    let _ = c.list.push_clip(Rect::new(r.x, r.y, r.w, r.h));
}

#[allow(unsafe_code)]
extern "C" fn host_pop_clip(ctx: *mut c_void) {
    // SAFETY: see `canvas`.
    let c = unsafe { canvas(ctx) };
    let _ = c.list.pop_clip();
}

fn area(r: Rect) -> paint::Area {
    paint::Area { x: r.x, y: r.y, w: r.w, h: r.h }
}

/// SAFETY: `ctx` is the `Canvas` that [`Frame::painted`] made the host with, which outlives the painter's call, and the painter calls on one thread, one call at a time.
#[allow(unsafe_code)]
unsafe fn canvas<'a>(ctx: *mut c_void) -> &'a mut Canvas<'a> {
    unsafe { &mut *ctx.cast::<Canvas<'a>>() }
}

#[allow(unsafe_code)]
extern "C" fn host_fill(ctx: *mut c_void, r: paint::Area, radius: i32, color: u32, alpha: u32) {
    // SAFETY: see `canvas`.
    let c = unsafe { canvas(ctx) };
    let _ = c.list.fill_round(Rect::new(r.x, r.y, r.w, r.h), radius, color, alpha);
}

#[allow(unsafe_code)]
extern "C" fn host_line(ctx: *mut c_void, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: u32) {
    // SAFETY: see `canvas`.
    let c = unsafe { canvas(ctx) };
    let _ = c.list.line((x0, y0), (x1, y1), width, color, 255);
}

#[allow(unsafe_code)]
extern "C" fn host_poly(ctx: *mut c_void, points: *const [i32; 2], n: usize, color: u32) {
    // SAFETY: see `canvas`; the painter's `points` are `n` pairs that live through the call.
    let (c, p) = unsafe { (canvas(ctx), core::slice::from_raw_parts(points, n)) };
    let pts: Vec<(i32, i32)> = p.iter().map(|p| (p[0], p[1])).collect();
    let _ = c.list.poly(&pts, color, 255);
}

#[allow(unsafe_code)]
extern "C" fn host_hole(ctx: *mut c_void, r: paint::Area) {
    // SAFETY: see `canvas`.
    let c = unsafe { canvas(ctx) };
    let hole = Rect::new(r.x, r.y, r.w, r.h).intersect(&c.visible);
    if !hole.is_empty() {
        c.holes.push(hole);
    }
}

/// The page: black over `area` but `holes`, where what the window service shows under the window's list (a surface, the wallpaper) is seen.
pub fn fill_page(l: &mut CommandList, area: Rect, holes: &[Rect]) {
    fill_but(l, area, holes, PAGE);
}

/// `color` over `area` but `holes`.
fn fill_but(l: &mut CommandList, area: Rect, holes: &[Rect], color: u32) {
    let mut ys: Vec<i32> = alloc::vec![area.y, area.bottom()];
    for h in holes {
        ys.extend([h.y.clamp(area.y, area.bottom()), h.bottom().clamp(area.y, area.bottom())]);
    }
    ys.sort_unstable();
    ys.dedup();
    for band in ys.windows(2) {
        let (y0, y1) = (band[0], band[1]);
        let mut xs: Vec<(i32, i32)> = holes.iter().filter(|h| h.y < y1 && h.bottom() > y0).map(|h| (h.x.max(area.x), h.right().min(area.right()))).collect();
        xs.sort_unstable();
        let mut x = area.x;
        for (a, b) in xs {
            if a > x {
                let _ = l.fill(Rect::new(x, y0, a - x, y1 - y0), color);
            }
            x = x.max(b);
        }
        if x < area.right() {
            let _ = l.fill(Rect::new(x, y0, area.right() - x, y1 - y0), color);
        }
    }
}

/// A piece of a part that scrolls, drawn apart from the frame (see [`Frame::scrolled`]): `list` is the content from `piece * PIECE` down, `PIECE` rows, drawn with that
/// row at the picture's top (x as in the window); the picture's top is at `top` in the window's coordinates, and only what is inside `at` (the part) shows.
/// `key` tells the pieces apart from frame to frame: the same key is the same rows of the same part, so a piece whose list did not change is not sent again.
#[derive(Clone, Debug)]
pub struct Scrolled {
    pub at: Rect,
    pub top: i32,
    /// How far to the side it lies ([`Frame::pivot`]: a tab's page on its way).
    pub left: i32,
    pub key: u32,
    pub list: CommandList,
    /// Where its page is cut out (the piece's coordinates).
    pub holes: Vec<Rect>,
    /// The piece brings its own page: the window has a hole under the whole part. Once a part is like that it stays so (see [`Frame::remembering`]).
    pub paged: bool,
}

/// How many rows of a part's content one piece holds (a picture the window service keeps: a piece coming into view is the only drawing scrolling costs).
pub const PIECE: i32 = 512;

impl Frame {
    /// A frame for a window of `size` with the shell's bars over its top and bottom (`insets`), in the look `theme` (the window service's: `os::app` gives it).
    pub fn new(size: (u32, u32), insets: (u32, u32), theme: Theme) -> Frame {
        // (the system's words and the size of text are this program's from here on; with high contrast the look is drawn as that makes it)
        crate::lang::set(crate::lang::Lang::from_u8(theme.lang));
        metallium_draw_soft::set_text_scale(theme.text_percent());
        let theme = theme.effective();
        Frame { list: CommandList::new(), size: (size.0 as i32, size.1 as i32), insets: (insets.0 as i32, insets.1 as i32), theme, input: None, now: 0, layered: false, subs: Vec::new(), parts_seen: 0, slide: None, drops: Vec::new(), sideways: Vec::new(), on_screen_only: false, moving_pages: false, fading: false, visible: None, holes: Vec::new(), scrolled_down: Vec::new(), shows: false, body: None, wallpaper: false, known: Vec::new() }
    }

    /// Leave `r` (window coordinates) uncovered by the page: a surface shown there (a viewfinder, a video) is seen through it. Nothing may be drawn there.
    pub fn see_through(&mut self, r: Rect) {
        self.shows = true;
        self.holes.push(r);
    }

    /// The parts that scroll and were drawn away from their top.
    /// Whether the page may be pulled down: not where a picture shows through it, which would not move with it.
    pub(crate) fn gives(&self) -> bool {
        !self.shows
    }

    /// Where what is under the title begins (the top of the window where there is no title).
    pub(crate) fn body(&self) -> i32 {
        self.body.unwrap_or(0)
    }

    pub fn scrolled_down(&self) -> &[Rect] {
        &self.scrolled_down
    }

    /// Whether the frame's window lies over the wallpaper ([`over_wallpaper`](Self::over_wallpaper)).
    pub fn is_over_wallpaper(&self) -> bool {
        self.wallpaper
    }

    /// The places marked with [`see_through`](Self::see_through) so far.
    /// Something a finger moves sideways is drawn at `r`: its whole row, across the window, is its own (`tall`: at least a row's height, for a thin slider).
    pub(crate) fn sideways(&mut self, r: Rect, tall: bool) {
        let h = if tall { (r.h + 24).max(self.row_height()) } else { r.h };
        self.sideways.push(Rect::new(0, r.y + r.h / 2 - h / 2, self.size.0, h));
    }

    /// Where the controls drawn that move sideways are ([`Frame::pivot`] leaves those fingers to them).
    pub fn sideways_areas(&self) -> &[Rect] {
        &self.sideways
    }

    /// Whether something drawn is still on its way to how it looks: draw again next tick (`os::app` does).
    pub fn is_fading(&self) -> bool {
        self.fading
    }

    /// The rows of the dropdowns drawn, where they are on the window.
    pub fn dropdowns(&self) -> &[Rect] {
        &self.drops
    }

    pub fn holes(&self) -> &[Rect] {
        &self.holes
    }

    /// The same frame, its parts that scroll drawn apart ([`into_parts`](Self::into_parts)) for the window to show as layers that move without being drawn again
    /// (`os::app` does this).
    pub fn layered(mut self) -> Frame {
        self.layered = true;
        self
    }

    /// The same frame, its window lying over the wallpaper (an app's, from `os::app`): the Magic controls are then holes in the page, open to the
    /// wallpaper, as Start's tiles are. Without it (a dialog, a panel of the shell's) they are solid: a hole there would show whatever app is under it.
    pub fn over_wallpaper(mut self) -> Frame {
        self.wallpaper = true;
        self
    }

    /// The same frame, told where the last one's pieces had holes (each piece's key, whether it brought its own page, and its holes), so that each is drawn once.
    ///
    /// A part that has once brought its own page goes on doing so, also while none of its drawn pieces has a hole: taking the page back and giving it again as
    /// holes come and go would draw every piece and the window anew each time, which stuttered a long page scrolled past its last switch.
    pub fn remembering(mut self, known: Vec<(u32, bool, Vec<Rect>)>) -> Frame {
        self.known = known;
        self
    }

    /// The same frame, drawn at tick `now` (`os::app` gives the clock's).
    pub fn at(mut self, now: u64) -> Frame {
        self.now = now;
        self
    }

    /// The tick this frame is drawn at.
    pub fn now(&self) -> u64 {
        self.now
    }

    /// How far along (0 to 1000) an animation begun at tick `since` and `ticks` long (each 10 ms) is, in this frame. Animate by this, not by counting ticks:
    /// it goes on between them, which at the screen's 60 pictures a second is the difference between smooth and stuttering.
    pub fn animation(&self, since: u64, ticks: u64) -> i32 {
        crate::anim::progress(self.now, since, ticks)
    }

    /// A scrolling part at `r`, its content `content_h` high: `draw` draws the content with its top at the `y` it is given, clipped to `r` (no scroll bar is drawn).
    /// Draw only what is inside [`visible`](Self::visible) (the rest is cut off anyway), and keep where things are in the content's own coordinates
    /// (what `Scroll::pointer` gives back): where the content is on the screen is not the `y` given.
    ///
    /// In a [`layered`](Self::layered) frame (an app's, from `os::app`) the content is drawn apart, in pieces of [`PIECE`] rows: those that show and those within
    /// two pieces of them. The window service keeps each piece's picture and only moves it while the content scrolls, so scrolling costs drawing only for a
    /// piece that comes near (`draw` is called once for each piece).
    pub fn scrolled(&mut self, r: Rect, s: &mut Scroll, content_h: i32, mut draw: impl FnMut(&mut Frame, i32)) {
        s.set_bounds(r.h, content_h);
        s.update(self.now);
        if s.offset() > 0 {
            self.scrolled_down.push(r);
        }
        if self.layered {
            let off = s.offset();
            let last = (content_h.max(r.h) - 1) / PIECE;
            let margin = if self.on_screen_only { 0 } else { 2 };
            let first = ((off / PIECE) - margin).max(0);
            let end = (((off + r.h - 1) / PIECE) + margin).min(last);
            // (the part's number in this frame, for the keys)
            let part = self.parts_seen;
            self.parts_seen += 1;
            let blank = |f: &Frame| {
                let mut sub = Frame::new((f.size.0 as u32, f.size.1 as u32), (f.insets.0 as u32, f.insets.1 as u32), f.theme).at(f.now);
                sub.visible = Some(Rect::new(r.x, 0, r.w, PIECE));
                sub.wallpaper = f.wallpaper;
                sub
            };
            let page = Rect::new(0, 0, self.size.0, PIECE);
            // (a tab's page: it shows across the whole of the pages' place, wherever it is in it, and brings its own ground with it)
            let (shows, left) = self.slide.map_or((r, 0), |(area, left)| (Rect::new(area.x, r.y, area.w, r.h), left));
            // (a piece with holes: the page under the whole part is cut out, and every piece brings its own page, holes and all, which moves with it over the
            // wallpaper. The page goes first, so it is laid where the holes were last time; a piece whose holes are elsewhere is drawn again)
            let known: Vec<(u32, bool, Vec<Rect>)> = self.known.iter().filter(|p| p.0 >> 16 == part).cloned().collect();
            let paged = self.slide.is_some() || known.iter().any(|p| p.1);
            let holes_of = |k: i32| known.iter().find(|p| p.0 == part << 16 | k as u32).map_or(&[][..], |p| &p.2[..]);
            let mut with_page = |f: &Frame, k: i32, holes: Option<&[Rect]>| {
                let mut sub = blank(f);
                if let Some(h) = holes {
                    fill_page(&mut sub.list, page, h);
                }
                draw(&mut sub, -k * PIECE);
                sub
            };
            // (while the pages move, a piece that does not show and is not there yet waits: drawn now, it took a share of every moving picture's 16.7 ms)
            let shows_now = |k: i32| (k + 1) * PIECE > off && k * PIECE < off + r.h;
            let there = |k: i32| known.iter().any(|p| p.0 == part << 16 | (k as u32 & 0xFFFF));
            let wanted = (first..=end).filter(|&k| !self.moving_pages || shows_now(k) || there(k));
            let mut pieces: Vec<(i32, Frame)> = wanted.map(|k| (k, with_page(self, k, paged.then(|| holes_of(k))))).collect();
            let now_paged = paged || pieces.iter().any(|p| !p.1.holes.is_empty());
            for (k, sub) in &mut pieces {
                if now_paged != paged || (now_paged && sub.holes != holes_of(*k)) {
                    let holes = sub.holes.clone();
                    *sub = with_page(self, *k, now_paged.then_some(&holes[..]));
                }
            }
            if now_paged {
                if !self.holes.contains(&shows) {
                    self.holes.push(shows);
                }
                // (pulled beyond an end, a page with nothing on it shows there: before the first piece, after the last)
                for k in [(first == 0).then_some(-1), (end == last).then_some(last + 1)].into_iter().flatten().filter(|&k| !self.on_screen_only && (!self.moving_pages || there(k))) {
                    let mut sub = blank(self);
                    fill_page(&mut sub.list, page, &[]);
                    pieces.push((k, sub));
                }
            }
            for (k, sub) in pieces {
                self.input = self.input.or(sub.input);
                self.fading |= sub.fading;
                // (a piece's own coordinates start where its window does)
                let dy = r.y + k * PIECE - off;
                let moved = |d: &Rect| Rect::new(d.x, d.y + dy, d.w, d.h);
                let within = |d: &Rect| d.y + d.h > r.y && d.y < r.y + r.h;
                self.drops.extend(sub.drops.iter().map(moved).filter(within));
                self.sideways.extend(sub.sideways.iter().map(moved).filter(within));
                self.subs.push(Scrolled { at: shows, top: r.y + k * PIECE - off, left, key: part << 16 | (k as u32 & 0xFFFF), list: sub.list, holes: sub.holes, paged: now_paged });
            }
            let _ = self.list.push_clip(r);
        } else {
            let _ = self.list.push_clip(r);
            let was = self.visible.replace(r);
            draw(self, r.y - s.offset());
            self.visible = was;
        }
        // (no scroll bar: apps show none)
        let _ = self.list.pop_clip();
    }

    /// The system's look this frame is drawn in: for colours of shapes the toolkit has no call for (`ink`, ...).
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// A tone's colour, as [`tile`](Self::tile) draws it: pressed, a lighter grey (the strong one's grey a little lighter).
    pub fn color(&self, tone: Tone, pressed: bool) -> u32 {
        let c = tone.color(&self.theme);
        match (pressed, tone) {
            (false, _) => c,
            (true, Tone::Accent) => mix(c, 0xFFFFFF, 60),
            (true, _) => PRESSED,
        }
    }

    /// What of the frame is drawn: inside [`scrolled`](Self::scrolled)'s `draw`, the part of the content that is (draw only what is in it); elsewhere the whole window.
    pub fn visible(&self) -> Rect {
        self.visible.unwrap_or(self.bounds())
    }

    /// The window's size.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// The whole window (its own coordinates).
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.size.0, self.size.1)
    }

    /// The window less the shell's bars: where touches are the app's.
    pub fn safe(&self) -> Rect {
        let (w, h) = self.size;
        Rect::new(0, self.insets.0, w, (h - self.insets.0 - self.insets.1).max(0))
    }

    /// The side margin of the shell's screens (the drawer's).
    pub fn margin(&self) -> i32 {
        self.metric(paint::MARGIN)
    }

    /// Where an app's content goes: the safe part less the margin all round.
    pub fn content(&self) -> Rect {
        let (s, m) = (self.safe(), self.margin());
        Rect::new(s.x + m, s.y + m, (s.w - 2 * m).max(0), (s.h - 2 * m).max(0))
    }

    /// A page's title, at the top of `content`, as it is written and of a modest size; returns where the content under it starts.
    pub fn title(&mut self, s: &str) -> i32 {
        let c = self.content();
        let y = self.paint(|p, h, st| (p.title)(h, st, area(c), paint::Str::new(s)));
        if self.body.is_none() {
            self.body = Some(y);
        }
        y
    }

    /// Text with its top left at (x, y).
    pub fn text(&mut self, x: i32, y: i32, face: FaceId, ink: Ink, s: &str) {
        let _ = self.list.label(x, y, face, self.theme.ink, ink.alpha(&self.theme), s);
    }

    /// Text with its top right at (right, y).
    pub fn text_right(&mut self, right: i32, y: i32, face: FaceId, ink: Ink, s: &str) {
        let (w, _) = measure(face, s);
        self.text(right - w, y, face, ink, s);
    }

    /// Text in the middle of `r`.
    pub fn text_centered(&mut self, r: Rect, face: FaceId, ink: Ink, s: &str) {
        let b = SoftMeasure.label_bounds(face, 0, 0, s);
        let _ = self.list.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, self.theme.ink, ink.alpha(&self.theme), s);
    }

    /// A tile as home's are: the page left open to the wallpaper (and what drifts over it). For a preview of tiles, in a window
    /// [over the wallpaper](Self::over_wallpaper); elsewhere it is grey.
    pub fn magic_tile(&mut self, r: Rect) {
        let alpha = if self.wallpaper {
            // (only what of it is in the piece being drawn, as a control's)
            let hole = r.intersect(&self.visible.unwrap_or(r));
            if !hole.is_empty() {
                self.holes.push(hole);
            }
            Theme::MAGIC_MARK as u32
        } else {
            255
        };
        let _ = self.list.fill_round(r, 0, Theme::PLAIN, alpha);
    }

    /// The colour for text and symbols the app draws as Magic, into [`list`](Self::list): the wallpaper shows through their shapes. Without a wallpaper
    /// under the window it is the ink.
    pub fn magic_ink(&mut self) -> u32 {
        if !self.wallpaper {
            return self.theme.ink;
        }
        // (an empty hole: a part that scrolls then brings its own page, which the letters can cut)
        self.holes.push(Rect::default());
        Theme::MAGIC_INK
    }

    /// A slider for a hue: the hues from red round to red along its line, the thumb at `value` (0 to 100; [`slider_value`] turns a finger's x into one).
    /// As high as every slider ([`slider_height`](Self::slider_height)), in the middle of `r`.
    pub fn hue_slider(&mut self, r: Rect, value: u8) {
        self.gradient_slider(r, value, |i| Theme::rgb(Theme::color((i * 359 / 100) as u16, 50)));
    }

    /// A slider over a run of colours: `color(0)` at its left to `color(100)` at its right, a thumb at `value`.
    pub fn gradient_slider(&mut self, r: Rect, value: u8, color: impl Fn(u32) -> u32) {
        self.sideways(r, true);
        const STRIPS: i32 = 36;
        let h = self.slider_height().min(r.h);
        let (y, line, thumb) = (r.y + (r.h - h) / 2, (h / 3).max(4), (h / 4).max(6));
        for i in 0..STRIPS {
            let (x0, x1) = (r.x + r.w * i / STRIPS, r.x + r.w * (i + 1) / STRIPS);
            let _ = self.list.fill(Rect::new(x0, y + (h - line) / 2, x1 - x0, line), color((i * 100 / (STRIPS - 1)) as u32));
        }
        let x = r.x + (r.w - thumb) * value.min(100) as i32 / 100;
        let _ = self.list.fill(Rect::new(x, y, thumb, h), self.theme.ink);
    }

    /// Draw only inside `r`: what `f` draws is cut to it, its Magic too.
    pub(crate) fn clipped(&mut self, r: Rect, f: impl FnOnce(&mut Frame)) {
        let was = self.visible;
        self.visible = Some(r.intersect(&self.visible()));
        let _ = self.list.push_clip(r);
        f(self);
        let _ = self.list.pop_clip();
        self.visible = was;
    }

    /// The tick this picture is drawn at.
    pub(crate) fn tick(&self) -> u64 {
        self.now
    }

    /// A picture to choose among others (a wallpaper): `image` filling `r`, lighter under the finger, framed in ink when it is the chosen one.
    pub fn picture_choice(&mut self, r: Rect, image: metallium_draw::ImageId, chosen: bool, pressed: bool) {
        let _ = self.list.blit_scaled(image, r, 0, 255);
        let ink = self.theme.ink;
        if pressed {
            let _ = self.list.fill_round(r, 0, ink, self.theme.pressed as u32);
        }
        if chosen {
            let t = (r.w / 32).max(3);
            for edge in [Rect::new(r.x, r.y, r.w, t), Rect::new(r.x, r.y + r.h - t, r.w, t), Rect::new(r.x, r.y + t, t, r.h - 2 * t), Rect::new(r.x + r.w - t, r.y + t, t, r.h - 2 * t)] {
                let _ = self.list.fill_round(edge, 0, ink, 255);
            }
        }
    }

    /// A control's body (a key, a square): as the toolkit image (or the built-in painter, [`crate::paint`]) draws it.
    pub fn tile(&mut self, r: Rect, tone: Tone, pressed: bool) {
        let tone = tone_of(tone);
        self.paint(|p, h, s| (p.tile)(h, s, area(r), tone, pressed as u32));
    }

    /// Run a painter with this frame as what it draws into.
    fn paint<R>(&mut self, f: impl FnOnce(&paint::Painter, &paint::Host, &paint::Style) -> R) -> R {
        let style = style(&self.theme, self.size, self.wallpaper);
        let visible = self.visible();
        painted(&mut self.list, &mut self.holes, visible, |p, h| f(p, h, &style))
    }

    /// One of the toolkit's measures ([`paint::Painter::metric`]).
    fn metric(&self, which: u32) -> i32 {
        let style = style(&self.theme, self.size, self.wallpaper);
        asked(|p, h| (p.metric)(h, &style, which))
    }

    /// A button: a square grey body with `label` in its middle, lighter while pressed; the strong button (the one action that matters most) is a lighter grey.
    /// A button is never Magic.
    pub fn button(&mut self, r: Rect, tone: Tone, label: &str, pressed: bool) {
        let tone = tone_of(tone);
        self.paint(|p, h, s| (p.button)(h, s, area(r), tone, pressed as u32, paint::Str::new(label)));
    }

    /// A card (a group of things, a notification): a square a step lighter than the page.
    pub fn card(&mut self, r: Rect) {
        self.paint(|p, h, s| (p.card)(h, s, area(r)));
    }

    /// A slider in `r` (a value from 0 to 100). [`slider_value`] turns a finger's x into the value.
    pub fn slider(&mut self, r: Rect, value: u8) {
        self.sideways(r, true);
        self.paint(|p, h, s| (p.slider)(h, s, area(r), value as u32));
    }

    /// A [`slider`](Self::slider) at a value of 0 to 10 000: for a position that moves by itself (a track playing) or follows a finger, which moves by the
    /// pixel and not in steps of a hundredth. [`slider_value_fine`] turns a finger's x into the value.
    pub fn slider_fine(&mut self, r: Rect, value: u16) {
        self.sideways(r, true);
        self.paint(|p, h, s| (p.slider_fine)(h, s, area(r), value as u32));
    }

    /// A [`slider`](Self::slider) on a card, in a window of its own, with the Magic of the sliders on a page: the wallpaper's picture (`image`, lying at `at` in
    /// window coordinates) on the line up to the thumb and on the thumb.
    pub fn slider_magic(&mut self, r: Rect, value: u8, image: metallium_draw::ImageId, at: Rect) {
        self.slider(r, value);
        let (plain, alpha) = (Theme::PLAIN, Theme::MAGIC_MARK as u32);
        for a in asked(|_, h| paint::slider_accent(h, area(r), value as u32)) {
            let part = Rect::new(a.x, a.y, a.w, a.h);
            if part.is_empty() {
                continue;
            }
            let _ = self.list.push_clip(part);
            let _ = self.list.blit_scaled(image, at, 0, 255);
            let _ = self.list.fill_round(part, 0, plain, alpha);
            let _ = self.list.pop_clip();
        }
    }

    /// How high every slider is drawn (in the middle of the rectangle given to it): lay sliders out this high.
    pub fn slider_height(&self) -> i32 {
        self.metric(paint::SLIDER_HEIGHT)
    }

    /// A colour to choose from, framed when `chosen`.
    pub fn swatch(&mut self, r: Rect, color: u32, chosen: bool) {
        self.paint(|p, h, s| (p.swatch)(h, s, area(r), color, chosen as u32));
    }

    /// A progress bar, `done` of 1000.
    pub fn progress(&mut self, r: Rect, done: u32) {
        self.paint(|p, h, s| (p.progress)(h, s, area(r), done));
    }

    /// An on/off switch in `r` (twice as wide as it is high is its shape); dimmed when it cannot be used.
    pub fn switch(&mut self, r: Rect, on: bool, enabled: bool) {
        self.paint(|p, h, s| (p.switch)(h, s, area(r), on as u32, enabled as u32));
    }

    /// A check box at the left of `r` with `label` after it, ticked when `checked`; dimmed when it cannot be used, lit while `pressed`. The whole of `r` is
    /// what a finger taps: the app turns `checked` over.
    pub fn checkbox(&mut self, r: Rect, label: &str, checked: bool, enabled: bool, pressed: bool) {
        self.paint(|p, h, s| (p.checkbox)(h, s, area(r), paint::Str::new(label), checked as u32, enabled as u32, pressed as u32));
    }

    /// A radio button with its label in the row `r`: one of a few of which one is chosen. Chosen, it is Magic.
    pub fn radio(&mut self, r: Rect, label: &str, chosen: bool, enabled: bool, pressed: bool) {
        self.paint(|p, h, s| (p.radio)(h, s, area(r), paint::Str::new(label), chosen as u32, enabled as u32, pressed as u32));
    }

    /// A dropdown in the row `r`: `label`, and `value` in a box with an arrow. A tap on it is for the app to ask for the list
    /// ([`AppWindow::pick`](crate::os::app::AppWindow::pick) with [`Pick::List`](crate::pick::Pick::List)), which drops down from the box.
    pub fn dropdown(&mut self, r: Rect, label: &str, value: &str, enabled: bool, pressed: bool) {
        self.drops.push(r);
        self.paint(|p, h, s| (p.dropdown)(h, s, area(r), paint::Str::new(label), paint::Str::new(value), enabled as u32, pressed as u32));
    }

    /// A number stepper in the row `r`: `label`, minus, `value` and plus. `pressed`: -1 the minus is held, 1 the plus, 0 neither. Its touches are
    /// [`Stepper`]'s, on the places [`stepper_parts`] names.
    pub fn stepper(&mut self, r: Rect, label: &str, value: &str, pressed: i32) {
        let which = match pressed {
            -1 => 1,
            1 => 2,
            _ => 0,
        };
        self.paint(|p, h, s| (p.stepper)(h, s, area(r), paint::Str::new(label), paint::Str::new(value), which));
    }

    /// A row of a settings list in `r`: `title`, and under it `summary` (dim) if there is one; at its right `value` (secondary). Lit while `pressed`. (`chevron`: a row
    /// that opens a page, which looks as any other.)
    pub fn row(&mut self, r: Rect, title: &str, summary: &str, value: &str, _chevron: bool, pressed: bool) {
        self.row_with(r, title, summary, value, 0, false, pressed);
    }

    /// A [`row`](Frame::row) with an on/off switch at its right end, its text kept clear of it.
    pub fn switch_row(&mut self, r: Rect, title: &str, summary: &str, on: bool, enabled: bool, pressed: bool) {
        self.row_with(r, title, summary, "", 1 + on as u32, enabled, pressed);
    }

    #[allow(clippy::too_many_arguments)]
    fn row_with(&mut self, r: Rect, title: &str, summary: &str, value: &str, switch: u32, enabled: bool, pressed: bool) {
        use paint::Str;
        self.paint(|p, h, s| (p.row)(h, s, area(r), Str::new(title), Str::new(summary), Str::new(value), switch, enabled as u32, pressed as u32));
    }

    /// A row of a list with a symbol at its left ([`Icon`]; `None`: none), on a small square of Magic (`plain`: the symbol alone); `chevron`: an arrow at its
    /// right, for a row that opens something; `dim`: one that cannot be used. A thin line under it with `divider`.
    #[allow(clippy::too_many_arguments)]
    pub fn list_row(&mut self, r: Rect, icon: Option<Icon>, title: &str, summary: &str, value: &str, look: RowLook, pressed: bool) {
        use paint::Str;
        let flags = look.chevron as u32 * paint::ROW_CHEVRON | look.dim as u32 * paint::ROW_DIM | look.divider as u32 * paint::ROW_DIVIDER | look.plain as u32 * paint::ROW_PLAIN_ICON;
        let icon = icon.map_or(0, Icon::number);
        self.paint(|p, h, s| (p.list_row)(h, s, area(r), icon, Str::new(title), Str::new(summary), Str::new(value), flags, pressed as u32));
    }

    /// A symbol in the middle of `r`, in the ink.
    pub fn icon(&mut self, r: Rect, icon: Icon, ink: Ink) {
        let color = mix(0, self.theme.ink, ink.alpha(&self.theme));
        self.paint(|p, h, s| (p.icon)(h, s, area(r), icon.number(), color));
    }

    /// A square button with a symbol instead of a word (add, delete, search): grey as every button, lighter while pressed.
    pub fn icon_button(&mut self, r: Rect, icon: Icon, pressed: bool) {
        self.button(r, Tone::Control, "", pressed);
        let side = r.w.min(r.h) / 2;
        self.icon(Rect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side), icon, Ink::Primary);
    }

    /// `text` from (x, y) on as many lines as it takes in `w`, broken between words (and where it has line breaks). Returns how high it came out.
    pub fn paragraph(&mut self, x: i32, y: i32, w: i32, face: FaceId, ink: Ink, text: &str) -> i32 {
        let (lh, lines) = (line_step(face), wrap(face, text, w));
        for (i, &(a, b)) in lines.iter().enumerate() {
            self.text(x, y + i as i32 * lh, face, ink, text[a..b].trim_end());
        }
        lines.len() as i32 * lh
    }

    /// `text` on one line at (x, y), ending in "..." where it is wider than `w`.
    pub fn text_fit(&mut self, x: i32, y: i32, w: i32, face: FaceId, ink: Ink, text: &str) {
        self.text(x, y, face, ink, &elide(face, text, w));
    }

    /// A group's heading in a list at (x, y): small, and Magic over the wallpaper; returns its height.
    pub fn heading(&mut self, x: i32, y: i32, s: &str) -> i32 {
        self.paint(|p, h, st| (p.heading)(h, st, x, y, paint::Str::new(s)))
    }

    /// The figure a page is about at (x, y), as large as text gets, with `caption` under it; returns its height.
    pub fn hero(&mut self, x: i32, y: i32, figure: &str, caption: &str) -> i32 {
        self.paint(|p, h, st| (p.hero)(h, st, x, y, paint::Str::new(figure), paint::Str::new(caption)))
    }

    /// How big a switch is drawn by [`switch_row`](Frame::switch_row): as high as a line of title text, twice as wide as it is high.
    pub fn switch_size(&self) -> (i32, i32) {
        let h = self.metric(paint::SWITCH_HEIGHT);
        (2 * h, h)
    }

    /// How high a [`row`](Frame::row) is: its title and summary with room around them.
    pub fn row_height(&self) -> i32 {
        self.metric(paint::ROW_HEIGHT)
    }

    /// A section's heading in a settings list, at (x, y): white, its first letter a capital and the rest small; returns its height.
    pub fn section(&mut self, x: i32, y: i32, s: &str) -> i32 {
        self.paint(|p, h, st| (p.section)(h, st, x, y, paint::Str::new(s)))
    }

    /// The body of a text box in `r`, as [`text_field`](Self::text_field) draws it, and what the text goes in: the rectangle, and its ink (white; in the box
    /// typed in, Magic). For what draws a box's text itself (the lock screen): every text box of the system looks alike.
    pub fn field_frame(&mut self, r: Rect, focused: bool) -> (Rect, u32) {
        let inner = self.paint(|p, h, s| (p.field_body)(h, s, area(r), focused as u32));
        (Rect::new(inner.x, inner.y, inner.w, inner.h), self.typed_ink(focused))
    }

    /// What the painters of a text box are told of `field` (see `paint::field_body`): whether its edge is Magic at all, and how much grey is still on it.
    fn field_edge(&mut self, field: &TextField) -> (u32, u64) {
        let (at, moving) = field.lit_at(self.now);
        self.fading |= moving;
        (if at == 0 { 0 } else { 1 | (((1000 - at) * 255 / 1000) as u32) << 8 }, at)
    }

    /// What something in a box whose edge is `at` (0 to 1000) Magic is drawn in, each ink at its strength: `plain` (white for what is typed, grey for the
    /// placeholder), Magic, or on the way the one fading in over the other (Magic letters cut as strongly as they are drawn).
    fn letter_inks(&mut self, plain: u32, at: u64) -> Vec<(u32, u32)> {
        match at {
            0 => alloc::vec![(plain, 255)],
            1000.. => alloc::vec![(self.magic_ink(), 255)],
            _ => alloc::vec![(plain, 255), (self.magic_ink(), (255 * at / 1000) as u32)],
        }
    }

    fn typed_ink(&mut self, focused: bool) -> u32 {
        if focused { self.magic_ink() } else { 0xFFFFFF }
    }

    /// A text field in `r`: its text (or `hint`, dimmed, while it is empty) on a control's body; while it is being typed in, an edge and the cursor, and the
    /// keyboard comes up for it. Longer text than fits scrolls so that the cursor stays in sight. What of it is selected is marked; a password shows as dots.
    pub fn text_field(&mut self, r: Rect, field: &TextField, hint: &str) {
        if field.wants_keyboard() {
            self.input = Some((field.kind, field.moved));
        }
        if field.takes_drags(r) {
            // (what is selected, or lines that scroll: a drag in it is the field's)
            self.sideways(r, false);
        }
        if field.multiline {
            self.text_lines(r, field, hint);
            return;
        }
        let focused = field.focused;
        let (edge, at) = self.field_edge(field);
        let inner = self.paint(|p, h, s| (p.field_body)(h, s, area(r), edge));
        let inner = Rect::new(inner.x, inner.y, inner.w, inner.h);
        let inks = self.letter_inks(0xFFFFFF, at);
        let high = measure(FIELD_FACE, "Ag").1;
        let y = r.y + (r.h - high) / 2;
        let _ = self.list.push_clip(inner);
        if field.text.is_empty() {
            for (ink, strength) in self.letter_inks(FIELD_HINT, at) {
                let _ = self.list.label(inner.x, y, FIELD_FACE, ink, strength, hint);
            }
        }
        let before = field.width_of(0, field.cursor);
        // (longer text than fits scrolls so that the cursor stays in sight)
        let shift = if focused { (before - inner.w + 8).max(0) } else { 0 };
        let x = inner.x - shift;
        self.field_text(field, (0, field.text.len()), x, y, r.y + r.h / 5, r.h * 3 / 5, &inks);
        if focused && field.selection().is_none() {
            self.cursor_bar(x + before, r.y + r.h / 5, r.h * 3 / 5, &inks);
        }
        let _ = self.list.pop_clip();
    }

    /// The bytes `a` to `b` of a field's text, from (x, y): the selected part of it marked over `top..top+high`, a password's characters as dots.
    #[allow(clippy::too_many_arguments)]
    fn field_text(&mut self, field: &TextField, (a, b): (usize, usize), x: i32, y: i32, top: i32, high: i32, inks: &[(u32, u32)]) {
        let first = field.text[..a].chars().count();
        let count = field.text[a..b].chars().count();
        if let Some((from, to)) = field.selection().filter(|_| field.focused) {
            let (from, to) = (from.clamp(first, first + count), to.clamp(first, first + count));
            if to > from {
                let (l, r) = (field.width_of(first, from), field.width_of(first, to));
                let _ = self.list.fill(Rect::new(x + l, top, r - l, high), SELECTED);
            }
        }
        for &(ink, strength) in inks {
            if field.hidden() {
                let d = DOT_W / 2;
                for i in 0..count {
                    glyph_dot(&mut self.list, x + i as i32 * DOT_W + d, top + high / 2, d / 2, ink, strength);
                }
            } else if count > 0 {
                let _ = self.list.label(x, y, FIELD_FACE, ink, strength, &field.text[a..b]);
            }
        }
    }

    /// The cursor of the box typed in, in each of the letters' inks.
    fn cursor_bar(&mut self, x: i32, y: i32, high: i32, inks: &[(u32, u32)]) {
        for &(ink, strength) in inks {
            polygon(&mut self.list, &[(x, y), (x + 4, y), (x + 4, y + high), (x, y + high)], ink, strength);
        }
    }

    /// A field of several lines: its lines from the one at the top, which follows the cursor while it is typed in.
    fn text_lines(&mut self, r: Rect, field: &TextField, hint: &str) {
        let focused = field.focused;
        let (edge, at_edge) = self.field_edge(field);
        let inner = self.paint(|p, h, s| (p.text_area)(h, s, area(r), edge));
        let inner = Rect::new(inner.x, inner.y, inner.w, inner.h);
        let inks = self.letter_inks(0xFFFFFF, at_edge);
        let w = inner.w - 4;
        field.width.set(w);
        let (lines, at) = field.lines(w);
        let lh = line_step(FIELD_FACE);
        let shown = (inner.h / lh).max(1) as usize;
        let mut top = field.top.get().min(lines.len().saturating_sub(shown));
        // (a finger dragging the text chooses what shows; typing or a tap brings the cursor back)
        if focused && !field.scrolled {
            top = top.clamp((at + 1).saturating_sub(shown), at);
        }
        field.top.set(top);
        let _ = self.list.push_clip(inner);
        if field.text.is_empty() {
            for (ink, strength) in self.letter_inks(FIELD_HINT, at_edge) {
                let _ = self.list.label(inner.x, inner.y, FIELD_FACE, ink, strength, hint);
            }
        }
        for (i, &line) in lines.iter().enumerate().skip(top).take(shown + 1) {
            let y = inner.y + (i - top) as i32 * lh;
            self.field_text(field, line, inner.x, y, y, lh - 6, &inks);
        }
        if focused && field.selection().is_none() && (top..=top + shown).contains(&at) {
            let from = field.text[..lines[at].0].chars().count();
            let x = inner.x + field.width_of(from, field.cursor);
            self.cursor_bar(x, inner.y + (at - top) as i32 * lh, lh - 6, &inks);
        }
        let _ = self.list.pop_clip();
    }

    /// Whether a text field drawn into this frame is being typed in.
    pub fn wants_input(&self) -> bool {
        self.input.is_some()
    }

    /// The keyboard wanted: which kind ([`InputKind`]) and how often a finger has put the cursor somewhere in its field (the keyboard forgets the word it was
    /// following then).
    pub fn input_wanted(&self) -> Option<(InputKind, u16)> {
        self.input
    }

    /// The drawing itself, for shapes the toolkit has no call for (in the [`theme`](Self::theme)'s colours).
    pub fn list(&mut self) -> &mut CommandList {
        &mut self.list
    }

    /// The finished drawing.
    pub fn into_list(self) -> CommandList {
        self.list
    }

    /// The finished drawing and, in a [`layered`](Self::layered) frame, its parts that scroll, in the order they were drawn.
    pub fn into_parts(self) -> (CommandList, Vec<Scrolled>) {
        (self.list, self.subs)
    }
}

/// The face text fields are drawn in.
pub const FIELD_FACE: FaceId = FaceId::Body;

/// Keys as characters (Linux key codes, a US layout): what a hardware keyboard and the on-screen keyboard both send.
pub mod keymap {
    pub const ESC: u32 = 1;
    pub const BACKSPACE: u32 = 14;
    pub const ENTER: u32 = 28;
    pub const SPACE: u32 = 57;
    pub const HOME: u32 = 102;
    pub const LEFT: u32 = 105;
    pub const UP: u32 = 103;
    pub const DOWN: u32 = 108;
    pub const RIGHT: u32 = 106;
    pub const END: u32 = 107;
    pub const DELETE: u32 = 111;
    /// The modifier bit of shift.
    pub const SHIFT: u32 = 1;

    /// (code, the character, with shift)
    const KEYS: [(u32, char, char); 47] = [
        (2, '1', '!'), (3, '2', '@'), (4, '3', '#'), (5, '4', '$'), (6, '5', '%'), (7, '6', '^'), (8, '7', '&'), (9, '8', '*'), (10, '9', '('), (11, '0', ')'),
        (12, '-', '_'), (13, '=', '+'),
        (16, 'q', 'Q'), (17, 'w', 'W'), (18, 'e', 'E'), (19, 'r', 'R'), (20, 't', 'T'), (21, 'y', 'Y'), (22, 'u', 'U'), (23, 'i', 'I'), (24, 'o', 'O'), (25, 'p', 'P'),
        (26, '[', '{'), (27, ']', '}'),
        (30, 'a', 'A'), (31, 's', 'S'), (32, 'd', 'D'), (33, 'f', 'F'), (34, 'g', 'G'), (35, 'h', 'H'), (36, 'j', 'J'), (37, 'k', 'K'), (38, 'l', 'L'),
        (39, ';', ':'), (40, '\'', '"'), (41, '`', '~'), (43, '\\', '|'),
        (44, 'z', 'Z'), (45, 'x', 'X'), (46, 'c', 'C'), (47, 'v', 'V'), (48, 'b', 'B'), (49, 'n', 'N'), (50, 'm', 'M'),
        (51, ',', '<'), (52, '.', '>'), (53, '/', '?'),
    ];

    /// A key code with this set types the character in its other bits: how the on-screen keyboard sends what no key has (accented letters, emoji).
    pub const CHAR: u32 = 0x0100_0000;

    /// The character a key types (`mods` with [`SHIFT`] or not).
    pub fn char_of(code: u32, mods: u32) -> Option<char> {
        if code & CHAR != 0 {
            return char::from_u32(code & !CHAR).filter(|c| !c.is_control());
        }
        if code == SPACE {
            return Some(' ');
        }
        KEYS.iter().find(|k| k.0 == code).map(|k| if mods & SHIFT != 0 { k.2 } else { k.1 })
    }

    /// The key (and its modifiers) that types `c`.
    pub fn key_of(c: char) -> Option<(u32, u32)> {
        if c == ' ' {
            return Some((SPACE, 0));
        }
        KEYS.iter().find_map(|k| if k.1 == c { Some((k.0, 0)) } else if k.2 == c { Some((k.0, SHIFT)) } else { None }).or_else(|| (!c.is_control()).then_some((CHAR | c as u32, 0)))
    }
}

/// What a key did to a [`TextField`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edit {
    /// Not a key for the field (or it is not being typed in).
    Ignored,
    /// The text or the cursor changed: draw again.
    Changed,
    /// Enter: the app acts on the text (send, search, add).
    Submit,
    /// Escape or back: typing is over (the field let go; draw again, the keyboard goes).
    Done,
}

/// What is typed into a field: which keyboard comes up for it.
pub use metallium_window_proto::InputKind;

/// What a selected part of a text is marked with.
const SELECTED: u32 = 0x555555;
/// How wide each character of a hidden password is, as a dot.
const DOT_W: i32 = 36;

/// One line of text the user types (a name, a search, a note). Draw it with [`Frame::text_field`]; give it the taps ([`TextField::tap`]) and the keys
/// ([`TextField::key`]) of the view; while it is being typed in the keyboard shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextField {
    text: String,
    /// Where the cursor is (in characters).
    cursor: usize,
    focused: bool,
    /// The system's keyboard is up for it: only after the user tapped the field ([`TextField::tap`]), never because an app [`focus`](TextField::focus)ed it (an
    /// app opening with a field ready to type in does not cover half the screen with the keyboard: the user asks for it by tapping the field).
    keyboard: bool,
    /// At most this many characters (0: no limit).
    pub max: usize,
    /// Several lines ([`TextField::multiline`]): Enter breaks the line, and the text wraps.
    multiline: bool,
    /// The first line that shows, and how wide a line was when it was last drawn (for the arrow keys).
    /// Shared by clones: a view that draws a copy of its field still keeps what the drawing found.
    top: Rc<Cell<usize>>,
    width: Rc<Cell<i32>>,
    /// The other end of what is selected (in characters), from the cursor.
    anchor: Option<usize>,
    /// What is typed in it: which keyboard comes up, and whether it shows.
    kind: InputKind,
    /// A password is shown as it is.
    revealed: bool,
    /// How often a finger has put the cursor somewhere.
    moved: u16,
    /// A finger in it: where it went down, the line that was at the top, and whether it is dragging.
    finger: Option<(u8, i32, i32, usize, bool)>,
    /// A finger dragged a long text: it stays where it was put until something is typed or tapped.
    scrolled: bool,
    /// Whether it was last drawn as typed in, and since which tick: its edge fades from grey to Magic, and back (shared by clones, as `top`).
    lit: Rc<Cell<Option<(bool, u64)>>>,
}

/// How long a text box's edge takes from grey to Magic (ticks of 10 ms).
const FIELD_FADE: u64 = 15;

impl TextField {
    pub fn new() -> TextField {
        TextField::default()
    }
    /// How far its edge is Magic at tick `now` (0 grey to 1000), and whether that is still changing.
    fn lit_at(&self, now: u64) -> (u64, bool) {
        let level = |on: bool, since: u64| {
            let k = crate::anim::progress(now, since, FIELD_FADE) as u64;
            if on { k } else { 1000 - k }
        };
        let (on, since) = match self.lit.get() {
            // (never drawn: it is as it is)
            None => (self.focused, now.saturating_sub(FIELD_FADE)),
            // (turned round: on from as far as it had come)
            Some((on, since)) if on != self.focused => {
                let at = level(on, since);
                let done = if self.focused { at } else { 1000 - at };
                (self.focused, now.saturating_sub(done * FIELD_FADE / 1000))
            }
            Some(as_it_was) => as_it_was,
        };
        self.lit.set(Some((on, since)));
        let at = level(on, since);
        (at, at != if on { 1000 } else { 0 })
    }

    /// A field that takes at most `max` characters.
    pub fn with_max(max: usize) -> TextField {
        TextField { max, ..TextField::default() }
    }
    /// A field of several lines (a note, a message) of at most `max` characters (0: no limit), drawn as high as it is given. The text wraps; Enter breaks the
    /// line; a tap on the first or last line that shows brings the next one in.
    pub fn multiline(max: usize) -> TextField {
        TextField { max, multiline: true, ..TextField::default() }
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    /// A field for a password of at most `max` characters: shown as dots ([`reveal`](TextField::reveal) shows it), never copied.
    pub fn password(max: usize) -> TextField {
        TextField { max, kind: InputKind::Password, ..TextField::default() }
    }
    /// A field for a number: a number pad comes up, and only what a number is made of is taken.
    pub fn number(max: usize) -> TextField {
        TextField { max, kind: InputKind::Number, ..TextField::default() }
    }
    /// A field for an email address: the keyboard has `@` at hand.
    pub fn email(max: usize) -> TextField {
        TextField { max, kind: InputKind::Email, ..TextField::default() }
    }
    pub fn kind(&self) -> InputKind {
        self.kind
    }
    /// Show a password as it is, or as dots again.
    pub fn reveal(&mut self, on: bool) {
        self.revealed = on;
    }
    pub fn is_revealed(&self) -> bool {
        self.revealed
    }
    fn hidden(&self) -> bool {
        self.kind == InputKind::Password && !self.revealed
    }
    /// Whether it takes this character.
    fn takes(&self, c: char) -> bool {
        match self.kind {
            InputKind::Number => c.is_ascii_digit() || ".,-+".contains(c),
            InputKind::Email => !c.is_whitespace(),
            _ => true,
        }
    }
    /// How wide the characters from `a` to `b` are drawn.
    fn width_of(&self, a: usize, b: usize) -> i32 {
        if self.hidden() {
            return b.saturating_sub(a) as i32 * DOT_W;
        }
        measure(FIELD_FACE, &self.text[self.byte_at(a)..self.byte_at(b.max(a))]).0
    }

    /// New text, the cursor at its end.
    pub fn set_text(&mut self, s: &str) {
        self.text = String::from(s);
        self.cursor = self.text.chars().count();
        self.anchor = None;
    }

    /// What is selected: its first character and the one after its last.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }
    /// The selected text (empty: nothing is).
    pub fn selected_text(&self) -> &str {
        self.selection().map_or("", |(a, b)| &self.text[self.byte_at(a)..self.byte_at(b)])
    }
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.chars().count();
    }
    /// Select the word at character `at` (or the run of what is not a word there). A password is selected whole.
    pub fn select_word(&mut self, at: usize) {
        let chars: Vec<char> = self.text.chars().collect();
        if chars.is_empty() {
            return;
        }
        if self.kind == InputKind::Password {
            self.select_all();
            return;
        }
        let at = at.min(chars.len() - 1);
        let word = |c: char| c.is_alphanumeric() || c == '\'';
        let same = |c: char| c != '\n' && word(c) == word(chars[at]) && c.is_whitespace() == chars[at].is_whitespace();
        let (mut a, mut b) = (at, at + 1);
        while a > 0 && same(chars[a - 1]) {
            a -= 1;
        }
        while b < chars.len() && same(chars[b]) {
            b += 1;
        }
        self.anchor = Some(a);
        self.cursor = b;
    }
    /// Take the selected part out. True: there was one.
    pub fn delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else { return false };
        let (x, y) = (self.byte_at(a), self.byte_at(b));
        self.text.replace_range(x..y, "");
        self.cursor = a;
        self.anchor = None;
        true
    }
    /// Insert `s` at the cursor (a paste): line breaks and other control characters become spaces, and what does not fit under `max` is left out.
    pub fn insert_str(&mut self, s: &str) {
        self.delete_selection();
        self.anchor = None;
        self.scrolled = false;
        for c in s.chars() {
            if self.max != 0 && self.text.chars().count() >= self.max {
                break;
            }
            if c == '\r' {
                continue;
            }
            let c = if c.is_control() && !(c == '\n' && self.multiline) { ' ' } else { c };
            if c != '\n' && !self.takes(c) {
                continue;
            }
            let b = self.byte_at(self.cursor);
            self.text.insert(b, c);
            self.cursor += 1;
        }
    }
    pub fn clear(&mut self) {
        self.set_text("");
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn is_focused(&self) -> bool {
        self.focused
    }
    /// Make it the field typed in, the cursor at the end: a hardware keyboard's keys go to it, but the system's keyboard does not come up (only a tap on the
    /// field brings that, [`TextField::tap`]).
    pub fn focus(&mut self) {
        self.focused = true;
        self.cursor = self.text.chars().count();
    }
    /// Stop typing in it (the keyboard goes, unless another field is typed in).
    pub fn blur(&mut self) {
        self.focused = false;
        self.keyboard = false;
        self.anchor = None;
    }
    /// Whether the system's keyboard is up for it (it was tapped and is still typed in).
    pub fn wants_keyboard(&self) -> bool {
        self.focused && self.keyboard
    }

    fn byte_at(&self, chars: usize) -> usize {
        self.text.char_indices().nth(chars).map(|(b, _)| b).unwrap_or(self.text.len())
    }

    /// The lines of a field of several, and the one the cursor is on.
    fn lines(&self, w: i32) -> (Vec<(usize, usize)>, usize) {
        let lines = wrap(FIELD_FACE, &self.text, w);
        let at = self.byte_at(self.cursor);
        let line = lines.iter().rposition(|l| l.0 <= at).unwrap_or(0);
        (lines, line)
    }

    /// The place (in characters) in the line from byte `a` to `b` nearest to `x` pixels from its start.
    fn nearest(&self, (a, b): (usize, usize), x: i32) -> usize {
        let first = self.text[..a].chars().count();
        let n = self.text[a..b].chars().count();
        let mut best = (first, i32::MAX);
        for i in first..=first + n {
            let d = (self.width_of(first, i) - x).abs();
            if d < best.1 {
                best = (i, d);
            }
        }
        best.0
    }

    /// The place (in characters) nearest to (x, y), the field drawn at `r`.
    pub fn index_at(&self, r: Rect, x: i32, y: i32) -> usize {
        if self.multiline {
            let pad = paint::TEXT_AREA_PAD;
            let (lines, _) = self.lines(r.w - 2 * pad - 4);
            let line = (self.top.get() as i32 + (y - r.y - pad).div_euclid(line_step(FIELD_FACE))).clamp(0, lines.len() as i32 - 1);
            return self.nearest(lines[line as usize], x - r.x - pad);
        }
        let pad = (r.h / 4).max(12);
        let shift = if self.focused { (self.width_of(0, self.cursor) - (r.w - 2 * pad).max(0) + 8).max(0) } else { 0 };
        self.nearest((0, self.text.len()), x - (r.x + pad) + shift)
    }

    /// A tap in a field of several lines at `r`.
    fn tap_lines(&mut self, r: Rect, x: i32, y: i32) {
        let pad = paint::TEXT_AREA_PAD;
        let (lines, _) = self.lines(r.w - 2 * pad - 4);
        let lh = line_step(FIELD_FACE);
        let shown = ((r.h - 2 * pad) / lh).max(1) as usize;
        let mut top = self.top.get().min(lines.len().saturating_sub(1));
        let line = (top + ((y - r.y - pad).max(0) / lh) as usize).min(lines.len() - 1);
        self.cursor = self.nearest(lines[line], x - r.x - pad);
        // (the first or last line that shows: one more comes into sight, so that all of it can be reached)
        if line == top && top > 0 {
            top -= 1;
        } else if line + 1 == top + shown && line + 1 < lines.len() {
            top += 1;
        }
        self.top.set(top);
    }

    /// Move the cursor `by` lines, as near as can be under where it is.
    fn move_line(&mut self, by: isize) {
        let (lines, line) = self.lines(self.width.get().max(1));
        let Some(to) = line.checked_add_signed(by).filter(|&l| l < lines.len()) else { return };
        let first = self.text[..lines[line].0].chars().count();
        let x = self.width_of(first, self.cursor);
        self.cursor = self.nearest(lines[to], x);
    }

    /// A tap at (x, y) of the view, the field being drawn at `r`: on it, typing starts there (the cursor goes to the nearest place between two characters); elsewhere,
    /// typing stops. True: draw again.
    pub fn tap(&mut self, r: Rect, x: i32, y: i32) -> bool {
        if !r.contains(x, y) {
            let was = self.focused;
            self.blur();
            return was;
        }
        self.anchor = None;
        self.scrolled = false;
        self.moved = self.moved.wrapping_add(1);
        if self.multiline {
            self.tap_lines(r, x, y);
        } else {
            self.cursor = self.index_at(r, x, y);
        }
        self.focused = true;
        self.keyboard = true;
        true
    }

    /// Whether a finger that goes down in the field at `r` drags something of the field's own (what is selected, or text that does not all show), so that the
    /// page under it is not to scroll.
    pub fn takes_drags(&self, r: Rect) -> bool {
        if self.focused && self.selection().is_some() {
            return true;
        }
        let pad = paint::TEXT_AREA_PAD;
        self.multiline && self.lines((r.w - 2 * pad - 4).max(1)).0.len() as i32 > (r.h - 2 * pad) / line_step(FIELD_FACE)
    }

    /// A finger on the field drawn at `r`, in place of [`tap`](TextField::tap) for one that also drags: a drag moves the nearer end of what is selected, or
    /// scrolls a long text; a finger that lifts where it went down is a tap. True: draw again.
    pub fn pointer(&mut self, r: Rect, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        const SLOP: i32 = 20;
        match phase {
            Phase::Down if r.contains(x, y) => {
                self.finger = Some((id, x, y, self.top.get(), false));
                false
            }
            Phase::Move => {
                let Some((_, x0, y0, top, dragging)) = self.finger.filter(|f| f.0 == id) else { return false };
                if !dragging && (x - x0).abs() <= SLOP && (y - y0).abs() <= SLOP {
                    return false;
                }
                self.finger = Some((id, x0, y0, top, true));
                if let Some((a, b)) = self.selection().filter(|_| self.focused) {
                    let at = self.index_at(r, x, y);
                    if !dragging {
                        // (the end nearer to where the finger went down is the one that moves)
                        let from = self.index_at(r, x0, y0);
                        let (other, near) = if from.abs_diff(a) < from.abs_diff(b) { (b, a) } else { (a, b) };
                        (self.anchor, self.cursor) = (Some(other), near);
                    }
                    if Some(at) != self.anchor {
                        self.cursor = at;
                    }
                    true
                } else if self.multiline {
                    let (lines, _) = self.lines(r.w - 2 * paint::TEXT_AREA_PAD - 4);
                    let shown = ((r.h - 2 * paint::TEXT_AREA_PAD) / line_step(FIELD_FACE)).max(1) as usize;
                    let to = (top as i32 + (y0 - y) / line_step(FIELD_FACE)).clamp(0, lines.len().saturating_sub(shown) as i32) as usize;
                    let moved = to != self.top.get();
                    self.top.set(to);
                    self.scrolled = true;
                    moved
                } else {
                    false
                }
            }
            Phase::Up => {
                let Some(f) = self.finger.take().filter(|f| f.0 == id) else { return false };
                if f.4 {
                    true
                } else {
                    self.tap(r, x, y)
                }
            }
            Phase::Cancel => {
                self.finger = None;
                false
            }
            _ => false,
        }
    }

    /// A long press at (x, y), the field drawn at `r`: typing starts and the word there is selected. Show the field's menu after it
    /// ([`crate::os::app::field_menu`]). The keyboard comes up.
    pub fn select_at(&mut self, r: Rect, x: i32, y: i32) -> bool {
        if !r.contains(x, y) {
            return false;
        }
        let at = self.index_at(r, x, y);
        self.finger = None;
        self.focused = true;
        self.keyboard = true;
        self.moved = self.moved.wrapping_add(1);
        self.select_word(at);
        true
    }

    /// A key (`code`, `down`, `mods` as `View::key` has them). Only keys going down while it is being typed in do anything.
    pub fn key(&mut self, code: u32, down: bool, mods: u32) -> Edit {
        use keymap::*;
        if !down || !self.focused {
            return Edit::Ignored;
        }
        let n = self.text.chars().count();
        // (a dragged view of a long text gives way to the cursor again)
        self.scrolled = false;
        match code {
            ESC => {
                self.blur();
                Edit::Done
            }
            BACKSPACE | DELETE if self.delete_selection() => Edit::Changed,
            LEFT | RIGHT | HOME | END | UP | DOWN if mods & SHIFT != 0 => {
                // (with Shift, the selection grows from where it began)
                let from = self.anchor.unwrap_or(self.cursor);
                self.key(code, down, mods & !SHIFT);
                self.anchor = Some(from);
                Edit::Changed
            }
            LEFT | RIGHT if self.selection().is_some() => {
                let (a, b) = self.selection().unwrap_or_default();
                self.cursor = if code == LEFT { a } else { b };
                self.anchor = None;
                Edit::Changed
            }
            HOME | END | UP | DOWN if self.anchor.take().is_some() => self.key(code, down, mods),
            ENTER if !self.multiline => Edit::Submit,
            ENTER => {
                self.insert_str("\n");
                Edit::Changed
            }
            UP if self.multiline => {
                self.move_line(-1);
                Edit::Changed
            }
            DOWN if self.multiline => {
                self.move_line(1);
                Edit::Changed
            }
            BACKSPACE if self.cursor > 0 => {
                let b = self.byte_at(self.cursor - 1);
                self.text.remove(b);
                self.cursor -= 1;
                Edit::Changed
            }
            DELETE if self.cursor < n => {
                let b = self.byte_at(self.cursor);
                self.text.remove(b);
                Edit::Changed
            }
            LEFT if self.cursor > 0 => {
                self.cursor -= 1;
                Edit::Changed
            }
            RIGHT if self.cursor < n => {
                self.cursor += 1;
                Edit::Changed
            }
            HOME => {
                self.cursor = 0;
                Edit::Changed
            }
            END => {
                self.cursor = n;
                Edit::Changed
            }
            BACKSPACE | DELETE | LEFT | RIGHT => Edit::Changed,
            _ => match char_of(code, mods) {
                Some(c) if !self.takes(c) => Edit::Changed,
                // (typing over what is selected replaces it)
                Some(_) if self.delete_selection() => self.key(code, down, mods),
                Some(c) if self.max == 0 || n < self.max => {
                    self.anchor = None;
                    let b = self.byte_at(self.cursor);
                    self.text.insert(b, c);
                    self.cursor += 1;
                    Edit::Changed
                }
                Some(_) => Edit::Changed,
                None => Edit::Ignored,
            },
        }
    }
}

/// How far from one line of `face` to the next.
pub fn line_step(face: FaceId) -> i32 {
    measure(face, "Ag").1 + 6
}

/// `text` broken into lines no wider than `w`: each line's first byte and the byte after its last. Broken at line breaks (which belong to no line) and
/// between words (a line keeps the spaces after its last word); a word wider than a line is broken where it must be. There is always a line, if an empty one.
pub fn wrap(face: FaceId, text: &str, w: i32) -> Vec<(usize, usize)> {
    let fits = |s: &str| measure(face, s.trim_end()).0 <= w;
    let mut lines = Vec::new();
    let mut base = 0;
    for para in text.split('\n') {
        let mut start = 0;
        let mut end = 0;
        for word in para.split_inclusive(' ') {
            if end > start && !fits(&para[start..end + word.len()]) {
                lines.push((base + start, base + end));
                start = end;
            }
            end += word.len();
            // (a word longer than a line)
            while !fits(&para[start..end]) {
                let cut = para[start..end].char_indices().map(|c| start + c.0).skip(1).take_while(|&i| fits(&para[start..i])).last();
                let Some(cut) = cut.or_else(|| para[start..end].char_indices().nth(1).map(|c| start + c.0)) else { break };
                lines.push((base + start, base + cut));
                start = cut;
            }
        }
        lines.push((base + start, base + end));
        base += para.len() + 1;
    }
    lines
}

/// `text` if it is no wider than `w`, else as much of it as fits with "..." after it.
pub fn elide(face: FaceId, text: &str, w: i32) -> String {
    if measure(face, text).0 <= w {
        return String::from(text);
    }
    let mut end = text.len();
    while end > 0 {
        end = text[..end].char_indices().next_back().map_or(0, |c| c.0);
        let s = alloc::format!("{}...", text[..end].trim_end());
        if measure(face, &s).0 <= w {
            return s;
        }
    }
    String::from("...")
}

/// A context menu: a short list of actions on a glass panel over the app's window, opened by a long press ([`crate::os::app`]'s `View::context_menu`) or by the app
/// (`AppWindow::show_menu`). It grows out of the finger and fades in, and shrinks and fades back when it closes, as the home screen's menus do; the app hears which item
/// was chosen (`View::menu_chosen`) with the menu's `tag`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    /// The app's name for this menu (which one it was, when an item is chosen).
    pub tag: u32,
    items: Vec<(String, bool)>,
}

impl Menu {
    pub fn new(tag: u32) -> Menu {
        Menu { tag, items: Vec::new() }
    }
    /// An item that can be chosen.
    pub fn item(self, label: &str) -> Menu {
        self.item_if(label, true)
    }
    /// An item that can be chosen only when `enabled` (else it shows dimmed).
    pub fn item_if(mut self, label: &str, enabled: bool) -> Menu {
        self.items.push((String::from(label), enabled));
        self
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn label(&self, i: usize) -> &str {
        self.items.get(i).map(|x| x.0.as_str()).unwrap_or("")
    }
    pub fn enabled(&self, i: usize) -> bool {
        self.items.get(i).is_some_and(|x| x.1)
    }
    fn painted_items(&self) -> Vec<paint::Item> {
        self.items.iter().map(|i| paint::Item { label: paint::Str::new(&i.0), enabled: i.1 as u32 }).collect()
    }
}

/// How high a menu's item is, the room above the first and below the last, and its corners (the home screen's menus').
/// A menu's rows (48 dp on the phone, as Android's) and the face of its items (body text, as Android's).
pub const MENU_ITEM_H: i32 = paint::MENU_ITEM_H;
pub const MENU_FACE: FaceId = FaceId::Body;
pub const MENU_RADIUS: i32 = 40;

/// Where a menu of `m` opens for a press at `at`, on a screen of `size` whose bars take `insets`: above the finger if it fits, else below it, inside the screen less its bars.
pub fn menu_rect(size: (i32, i32), insets: (i32, i32), at: (i32, i32), m: &Menu) -> Rect {
    let items = m.painted_items();
    let screen = paint::Area { x: 0, y: 0, w: size.0, h: size.1 };
    let r = asked(|p, h| (p.menu_rect)(h, screen, insets.0, insets.1, at.0, at.1, items.as_ptr(), items.len()));
    Rect::new(r.x, r.y, r.w, r.h)
}

/// Which item is at (x, y) of the menu's own window (`size` its size).
pub fn menu_item_at(size: (i32, i32), m: &Menu, x: i32, y: i32) -> Option<usize> {
    let i = (paint::current().menu_item_at)(size.0, m.len(), x, y);
    usize::try_from(i).ok()
}

/// A menu's picture (its own coordinates): a dark grey square, its items as written, the one `pressed` lighter, everything at `shown` (of 255: it
/// fades in and out).
pub fn menu_list(t: &Theme, size: (i32, i32), m: &Menu, pressed: Option<usize>, shown: u32) -> CommandList {
    let mut l = CommandList::new();
    let items = m.painted_items();
    let style = style(t, size, false);
    let pressed = pressed.map_or(-1, |p| p as i32);
    painted(&mut l, &mut Vec::new(), Rect::new(0, 0, size.0, size.1), |p, h| (p.menu_draw)(h, &style, size.0, size.1, items.as_ptr(), items.len(), pressed, shown));
    l
}

/// A menu at `t` (of 1000) of its way open: where it shows (growing out of `at`, a fifth of its size there), its glass (clearing in) and its shadow.
pub fn menu_step(th: &Theme, r: Rect, at: (i32, i32), t: i32) -> (Rect, GlassSpec, ShadowSpec) {
    let t = t.clamp(0, 1000);
    let lerp = |a: i32, b: i32| a + (b - a) * t / 1000;
    let small = Rect::new(at.0.clamp(r.x, r.x + r.w) - r.w / 10, at.1.clamp(r.y, r.y + r.h) - r.h / 10, r.w / 5, r.h / 5);
    let s = Rect::new(lerp(small.x, r.x), lerp(small.y, r.y), lerp(small.w, r.w).max(1), lerp(small.h, r.h).max(1));
    let g = GlassSpec { blur: lerp(0, th.blur as i32) as u8, tint_alpha: lerp(0, th.tint_alpha as i32) as u8, ..th.glass(MENU_RADIUS) };
    let sh = panel_shadow();
    (s, g, ShadowSpec { alpha: lerp(0, sh.alpha as i32) as u8, ..sh })
}

/// Fast at first, gentle at the end (of 1000).
pub fn ease_out(t: i32) -> i32 {
    let u = 1000 - t.clamp(0, 1000) as i64;
    (1000 - u * u * u / 1_000_000) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strong_control_is_a_hole_only_over_the_wallpaper() {
        let t = Theme::default();
        let r = Rect::new(100, 300, 400, 120);
        let alpha = |f: &mut Frame| match f.list().commands()[0] {
            metallium_draw::Cmd::FillRound { alpha, .. } => alpha,
            ref c => panic!("{c:?}"),
        };
        for (tone, pressed) in [(Tone::Accent, false), (Tone::Accent, true), (Tone::Control, true), (Tone::Card, true)] {
            let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper();
            f.button(r, tone, "Go", pressed);
            assert_eq!(alpha(&mut f), 255, "a button is solid, pressed or not");
            assert!(f.holes().is_empty(), "and never open to the wallpaper");
        }
        let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper();
        f.magic_tile(r);
        assert_eq!(alpha(&mut f), Theme::MAGIC_MARK as u32);
        assert_eq!(f.holes(), &[r]);
        // in a part that scrolls, drawn apart: the page is cut out under the part, and the piece brings its own with the hole
        let area = Rect::new(0, 200, 1080, 1000);
        let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper().layered();
        let mut s = Scroll::new();
        f.scrolled(area, &mut s, 800, |f, top| f.magic_tile(Rect::new(100, top + 50, 400, 120)));
        assert_eq!(f.holes(), &[Rect::new(0, 200, 1080, 1000)]);
        let (_, parts) = f.into_parts();
        assert!(matches!(parts[0].list.commands()[0], metallium_draw::Cmd::FillRound { .. } | metallium_draw::Cmd::Fill { .. }));
        assert!(parts[0].list.commands().len() > 3);
        // told the holes, the next frame draws each piece once, the same; pulled past the top, a bare page is there above the first
        let known: Vec<_> = parts.iter().map(|p| (p.key, p.paged, p.holes.clone())).collect();
        let mut drawn = 0;
        let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper().layered().remembering(known);
        f.scrolled(area, &mut s, 800, |f, top| {
            drawn += 1;
            f.magic_tile(Rect::new(100, top + 50, 400, 120))
        });
        let (_, again) = f.into_parts();
        assert_eq!(drawn, 2, "two pieces cover the part, each drawn once");
        assert_eq!((again[0].holes.clone(), again.len()), (parts[0].holes.clone(), parts.len()));
        assert_eq!(again.iter().filter(|p| p.top < area.y).count(), 1);
    }

    #[test]
    fn a_part_keeps_its_page_once_no_hole_is_near() {
        let t = Theme::default();
        let (r, long) = (Rect::new(0, 200, 1080, 1000), 10 * PIECE);
        let mut s = Scroll::new();
        let mut frame = |s: &mut Scroll, known| {
            let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper().layered().remembering(known);
            // (one Magic tile at the top of a long page)
            f.scrolled(r, s, long, |f, top| f.magic_tile(Rect::new(100, top + 50, 400, 120)));
            assert_eq!(f.holes(), &[r], "the window stays open under the part");
            let (_, parts) = f.into_parts();
            parts.into_iter().map(|p| (p.key, p.paged, p.holes)).collect::<Vec<_>>()
        };
        let top = frame(&mut s, Vec::new());
        // (to the bottom: nothing Magic is anywhere near)
        s.set_bounds(r.h, long);
        s.reveal(long - 10, 10);
        let bottom = frame(&mut s, top);
        assert!(bottom.iter().all(|p| p.1 && p.2.is_empty()), "every piece still brings its page");
        frame(&mut s, bottom);
    }

    #[test]
    fn a_checked_box_is_magic_and_a_disabled_unchecked_one_is_not() {
        let t = Theme::default();
        let r = Rect::new(0, 0, 600, 120);
        let holes = |checked, enabled| {
            let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper();
            f.checkbox(r, "Box", checked, enabled, false);
            (f.holes().len(), f.list().commands().iter().filter(|c| matches!(c, metallium_draw::Cmd::Line { .. })).count())
        };
        assert_eq!(holes(true, true), (1, 2), "the box open to the wallpaper, and the tick's two lines");
        assert_eq!(holes(false, true), (1, 0), "an outline of Magic, no tick");
        assert_eq!(holes(false, false), (0, 0), "disabled: a plain outline");
    }

    #[test]
    fn switches_and_sliders_are_holes_over_the_wallpaper() {
        let t = Theme::default();
        let r = Rect::new(100, 300, 600, 90);
        let holes = |value: u8| {
            let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper();
            f.slider(r, value);
            f.holes().to_vec()
        };
        // (the slider is the toolkit's height in the middle of what the app gave it)
        let own = Rect::new(r.x, r.y + (r.h - slider_height()) / 2, r.w, slider_height());
        assert_eq!((holes(0), holes(60), holes(100)), (alloc::vec![own], alloc::vec![own], alloc::vec![own]), "dragging does not move the hole");
        let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper();
        f.switch(Rect::new(0, 0, 120, 60), false, true);
        assert_eq!(f.holes(), &[Rect::new(0, 0, 120, 60)], "off: the backdrop too");
        let mut f = Frame::new((1080, 2340), (0, 0), t).over_wallpaper();
        f.switch(Rect::new(0, 0, 120, 60), false, false);
        assert!(f.holes().is_empty(), "off and disabled: an outline, as before");
        f.switch(Rect::new(0, 100, 120, 60), true, true);
        assert_eq!(f.holes(), &[Rect::new(0, 100, 120, 60)]);
        let mut f = Frame::new((1080, 2340), (0, 0), t);
        f.slider(r, 50);
        f.switch(r, true, true);
        assert!(f.holes().is_empty(), "the shell's own stay solid");
    }

    #[test]
    fn safe_area_and_content_keep_clear_of_the_bars() {
        let f = Frame::new((1080, 2340), (120, 60), Theme::default());
        assert_eq!(f.bounds(), Rect::new(0, 0, 1080, 2340));
        assert_eq!(f.safe(), Rect::new(0, 120, 1080, 2160));
        let (c, m) = (f.content(), f.margin());
        assert_eq!((c.x, c.y, c.x + c.w + m, c.y + c.h + m), (m, 120 + m, 1080, 2340 - 60));
        // (no bars: the whole window)
        assert_eq!(Frame::new((100, 200), (0, 0), Theme::default()).safe(), Rect::new(0, 0, 100, 200));
    }

    #[test]
    fn a_menu_opens_by_the_finger_inside_the_screen_and_knows_its_items() {
        let m = Menu::new(7).item("Copy").item_if("Paste", false).item("Select all");
        let (size, insets) = ((1080, 2340), (120, 60));
        // above the finger when there is room, below it near the top; never under the bars or off the sides
        let r = menu_rect(size, insets, (540, 1500), &m);
        assert!(r.bottom() <= 1500 && r.h == 3 * MENU_ITEM_H + 24, "{r:?}");
        let r = menu_rect(size, insets, (1070, 200), &m);
        assert!(r.y >= 200 && r.x + r.w <= 1060 && r.y >= 130, "{r:?}");
        let r = menu_rect(size, insets, (10, 2330), &m);
        assert!(r.x >= 20 && r.bottom() <= 2340 - 60, "{r:?}");
        // its items, top to bottom; nothing in the room around them
        let own = (r.w, r.h);
        assert_eq!(menu_item_at(own, &m, 50, 5), None);
        assert_eq!(menu_item_at(own, &m, 50, 12 + 10), Some(0));
        assert_eq!(menu_item_at(own, &m, 50, 12 + MENU_ITEM_H + 1), Some(1));
        assert_eq!(menu_item_at(own, &m, 50, r.h - 13), Some(2));
        assert_eq!(menu_item_at(own, &m, 50, r.h - 5), None);
        assert!(m.enabled(0) && !m.enabled(1) && !m.enabled(9));
        // a disabled item is dimmed and is not lit under the finger; everything fades with `shown`
        let t = Theme::default();
        let l = menu_list(&t, own, &m, Some(1), 255);
        // (the body, with no edge round it, then the three items)
        assert_eq!(l.commands().len(), 4, "no edge, and no highlight under a disabled item");
        assert!(matches!(l.commands()[2], metallium_draw::Cmd::Label { alpha: 110, .. }));
        let l = menu_list(&t, own, &m, Some(0), 128);
        assert!(matches!(l.commands()[0], metallium_draw::Cmd::FillRound { .. }));
        assert!(matches!(l.commands()[2], metallium_draw::Cmd::Label { alpha: 128, .. }));
        // it grows out of the finger into its place, its glass clearing in
        let (s0, g0, sh0) = menu_step(&t, r, (500, 1500), 0);
        let (s1, g1, sh1) = menu_step(&t, r, (500, 1500), 1000);
        assert!(s0.w == r.w / 5 && s0.h == r.h / 5 && (g0.blur, g0.tint_alpha, sh0.alpha) == (0, 0, 0));
        assert_eq!((s1, g1, sh1.alpha), (r, t.glass(MENU_RADIUS), panel_shadow().alpha));
        assert_eq!((ease_out(0), ease_out(1000)), (0, 1000));
        assert!(ease_out(500) > 500);
    }

    #[test]
    fn a_field_fades_to_magic_and_back() {
        let mut f = TextField::new();
        assert_eq!(f.lit_at(100), (0, false));
        f.focus();
        f.insert_str("x");
        let (at, moving) = f.lit_at(200);
        assert!(at == 0 && moving, "it starts grey");
        // half way, the letters are white with Magic coming over them
        let mut frame = Frame::new((1080, 2340), (0, 0), Theme::default()).at(200 + FIELD_FADE / 2).over_wallpaper();
        frame.text_field(Rect::new(0, 0, 600, 140), &f, "Name");
        let letters: Vec<(u32, u32)> = frame.list().commands().iter().filter_map(|c| match *c {
            metallium_draw::Cmd::Label { color, alpha, .. } => Some((color, alpha)),
            _ => None,
        }).collect();
        assert!(matches!(letters[..], [(0xFFFFFF, 255), (Theme::MAGIC_INK, a)] if a > 60 && a < 200), "{letters:?}");
        // and so does an empty box's placeholder
        let mut g = TextField::new();
        g.lit_at(0);
        g.focus();
        g.lit_at(100);
        let mut frame = Frame::new((1080, 2340), (0, 0), Theme::default()).at(100 + FIELD_FADE / 2).over_wallpaper();
        frame.text_field(Rect::new(0, 0, 600, 140), &g, "Name");
        let hint: Vec<u32> = frame.list().commands().iter().filter_map(|c| match *c {
            metallium_draw::Cmd::Label { color, .. } => Some(color),
            _ => None,
        }).collect();
        assert_eq!(hint, [FIELD_HINT, Theme::MAGIC_INK]);
        assert_eq!(f.lit_at(200 + FIELD_FADE), (1000, false));
        // left half way, it goes back from there
        f.blur();
        f.lit_at(300);
        f.focus();
        let (half, _) = f.lit_at(300 + FIELD_FADE / 2);
        assert!(half > 400 && half < 1000, "{half}");
    }

    #[test]
    fn a_text_field_types_edits_and_asks_for_the_keyboard_only_while_typed_in() {
        use keymap::*;
        let mut f = TextField::new();
        let r = Rect::new(100, 300, 800, 120);
        // keys do nothing until it is tapped
        assert_eq!(f.key(30, true, 0), Edit::Ignored);
        assert!(f.tap(r, 150, 350) && f.is_focused());
        for (code, mods) in [(35, SHIFT), (18, 0), (38, 0), (38, 0), (24, 0)] {
            assert_eq!(f.key(code, true, mods), Edit::Changed);
            assert_eq!(f.key(code, false, mods), Edit::Ignored, "only a key going down types");
        }
        assert_eq!(f.text(), "Hello");
        assert_eq!(f.key(SPACE, true, 0), Edit::Changed);
        for c in "w0rld!".chars() {
            let (code, mods) = keymap::key_of(c).unwrap();
            assert_eq!(char_of(code, mods), Some(c));
            f.key(code, true, mods);
        }
        assert_eq!(f.text(), "Hello w0rld!");
        // the cursor moves; deleting and inserting happen where it is
        f.key(HOME, true, 0);
        f.key(DELETE, true, 0);
        f.key(35, true, SHIFT);
        f.key(RIGHT, true, 0);
        f.key(BACKSPACE, true, 0);
        f.key(18, true, 0);
        assert_eq!((f.text(), f.cursor()), ("Hello w0rld!", 2));
        f.key(END, true, 0);
        assert_eq!(f.key(ENTER, true, 0), Edit::Submit);
        // a tap places the cursor between two characters; a tap elsewhere ends typing, as Escape does
        assert!(f.tap(r, r.x + r.h / 3, 350));
        assert_eq!(f.cursor(), 0);
        assert!(f.tap(r, 10, 10) && !f.is_focused());
        assert!(!f.tap(r, 10, 10), "already not typed in: nothing to draw");
        f.focus();
        assert_eq!(f.key(ESC, true, 0), Edit::Done);
        assert!(!f.is_focused());
        // a limit
        let mut g = TextField { max: 2, ..TextField::new() };
        g.focus();
        for _ in 0..4 {
            g.key(30, true, 0);
        }
        assert_eq!(g.text(), "aa");
        // the frame asks for the keyboard only while a field the user tapped is typed in: an app focusing it is not enough
        let mut fr = Frame::new((1080, 2340), (0, 0), Theme::default());
        fr.text_field(r, &g, "Name");
        assert!(g.is_focused() && !fr.wants_input(), "focused by the app: no keyboard");
        assert!(g.tap(r, r.x + 10, r.y + 10));
        let mut fr = Frame::new((1080, 2340), (0, 0), Theme::default());
        fr.text_field(r, &g, "Name");
        assert!(fr.wants_input(), "tapped: the keyboard comes up");
        g.blur();
        let mut fr = Frame::new((1080, 2340), (0, 0), Theme::default());
        fr.text_field(r, &g, "Name");
        assert!(!fr.wants_input());
        let l = fr.into_list();
        assert!(l.open_clips() == 0, "the clip is closed");
    }

    #[test]
    fn glyph_shapes_are_round_and_filled() {
        let mut l = CommandList::new();
        glyph_bar(&mut l, Rect::new(10, 10, 60, 12), 0xFFFFFF, 255); // across
        glyph_bar(&mut l, Rect::new(100, 10, 12, 60), 0xFFFFFF, 255); // down
        glyph_dot(&mut l, 150, 40, 10, 0xFFFFFF, 255);
        let (w, h) = (200, 100);
        let mut buf = alloc::vec![0u32; (w * h) as usize];
        let mut c = metallium_gfx::Canvas::new(&mut buf, w, h, w);
        metallium_draw_soft::render(&l, &metallium_draw::NoImages, &mut c);
        let px = |x: i32, y: i32| buf[(y * w + x) as usize] & 0xFF;
        // filled in the middle and at the ends' centres; the corners of their boxes are outside the round ends; nothing past them
        for (x, y) in [(40, 16), (12, 16), (68, 16), (106, 40), (106, 12), (106, 68), (150, 40), (150, 32)] {
            assert_eq!(px(x, y), 0xFF, "filled at ({x}, {y})");
        }
        for (x, y) in [(10, 10), (69, 21), (100, 10), (111, 69), (141, 31), (40, 8), (40, 24), (98, 40), (161, 40)] {
            assert_eq!(px(x, y), 0, "empty at ({x}, {y})");
        }
    }

    #[test]
    fn the_default_look_is_the_shells_and_a_frame_draws_in_the_look_it_is_given() {
        let t = Theme::default();
        let g = t.glass(0);
        assert_eq!((g.blur, g.tint, g.tint_alpha, g.edge, g.radius), (50, 0x0B1020, 70, 1, 0));
        assert_eq!(t.glass(999).radius, 255);
        assert_eq!((Tone::Control.color(&t), Tone::Accent.color(&t), Tone::Card.color(&t)), (CONTROL, Theme::PLAIN, CHROME));
        assert_eq!(mix(0x000000, 0xFFFFFF, 255), 0xFFFFFF);
        assert_eq!(mix(0x3B4660, 0xFFFFFF, 0), 0x3B4660);
        assert!(Ink::Primary.alpha(&t) > Ink::Secondary.alpha(&t) && Ink::Secondary.alpha(&t) > Ink::Dim.alpha(&t) && Ink::Dim.alpha(&t) > Ink::Disabled.alpha(&t));
        // another look: the same calls draw in its colours
        let orange = Theme { ink: 0x101010, ..t };
        let mut f = Frame::new((400, 400), (0, 0), orange);
        f.tile(Rect::new(0, 0, 90, 90), Tone::Accent, false);
        f.text(10, 200, FaceId::Title, Ink::Dim, "a");
        let l = f.into_list();
        assert!(matches!(l.commands()[0], metallium_draw::Cmd::FillRound { color: Theme::PLAIN, .. }));
        assert!(matches!(l.commands()[1], metallium_draw::Cmd::Label { color: 0x101010, alpha: 170, .. }));
        let mut l = CommandList::new();
        polygon(&mut l, &[(1, 2), (3, 4), (5, 2)], 0xFFFFFF, 255);
        assert!(!l.is_empty());
        let mut f = Frame::new((400, 400), (0, 0), t);
        f.button(Rect::new(10, 10, 150, 150), Tone::Accent, "=", true);
        assert!(!f.into_list().is_empty());
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn button_labels_share_a_line_whatever_their_letters() {
        let y = |s: &str, own: bool| {
            let mut f = Frame::new((400, 400), (0, 0), Theme::default());
            if own {
                label_centred(f.list(), Rect::new(0, 0, 400, 110), FaceId::Title, 0xFFFFFF, 255, s);
            } else {
                f.button(Rect::new(0, 0, 400, 110), Tone::Control, s, false);
            }
            f.into_list().commands().iter().find_map(|c| if let metallium_draw::Cmd::Label { y, .. } = c { Some(*y) } else { None }).unwrap()
        };
        for own in [false, true] {
            assert_eq!(y("Pick a photo", own), y("Share a note", own));
            assert_eq!(y("yggy", own), y("OK", own));
        }
        assert_eq!(y("Pick a photo", false), y("Pick a photo", true));
    }
}
