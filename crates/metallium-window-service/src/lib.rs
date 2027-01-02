//! The window service's core: the compositor of Metallium-OS without a single system call.
//!
//! [`WindowService`] holds the clients (programs that said HELLO), their windows, the layers, the glass regions and what has changed on the screen. The system around it
//! (the screen task, or a test) does four things:
//!
//! * `connect` / `disconnect` a client when a program appears or ends, and `set_shell` when the program manager says it is a shell client;
//! * hands every request to [`WindowService::request`] and sends back the answer;
//! * feeds input to [`WindowService::pointer`] and [`WindowService::key`];
//! * calls [`WindowService::compose_scene`] when [`WindowService::needs_frame`], with the GPU (or [`SoftScene`], the same drawn by the CPU), and presents the whole screen.
//!
//! **Layers**, back to front: wallpaper, the one app on top (the other apps are not shown), popups, overlays. Inside a layer the window raised last is on top.
//! **Glass**: a window's glass regions blur everything drawn below the window, before the window's own picture is drawn over them (see `scene`).
#![no_std]
extern crate alloc;

pub mod hibernate;

use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{wire, Frame, ImageId, ImageRef, Images};
use metallium_draw_soft::{render_at, SoftMeasure};
use metallium_gfx::{Canvas, Rect};
use metallium_window_proto::MAGIC_IMAGE;
use metallium_window_proto::*;

pub use metallium_glass as glass;
mod scene;
mod particles;
mod wave;
mod wallpaper;
pub use wallpaper::gradient;
mod soft;
pub use scene::{Entry, SceneGpu, SCENE_PICS, TILE};
pub use soft::{SoftFrame, SoftScene};
pub use metallium_window_proto as proto;

const MAX_CLIENTS: usize = 32;
const MAX_WINDOWS_TOTAL: usize = 64;
const MAX_COMMANDS: usize = 8192;
const MAX_DATA: usize = 128 * 1024;
/// Largest glass pane in either direction, in pixels (the blur needs memory in proportion).
const MAX_GLASS_SIDE: i32 = 4096;

/// Where the clients' session pages live. The OS gives a shared-memory object for each; a test gives vectors ([`HeapPages`]).
pub trait Pages {
    /// Make the page for a client (zeroed). False: out of memory.
    fn create(&mut self, client: u32) -> bool;
    fn get(&mut self, client: u32) -> Option<&mut [u32]>;
    fn release(&mut self, client: u32);
    /// What the client is told in HELLO: the capability slot (or a handle) it finds the page under. The OS gives the page to the client here, the first time. A negative
    /// number (as an `i64`) means that could not be done: HELLO then fails.
    fn slot(&mut self, client: u32) -> u64;
    /// A surface's memory for window `key` (its id), `words` long, zeroed, for `client`. False: no memory.
    fn surface_make(&mut self, key: u32, client: u32, words: usize) -> bool;
    fn surface(&mut self, key: u32) -> Option<&mut [u32]>;
    /// The slot the client finds the surface's memory under (given to it the first time); negative (as an `i64`): could not be done.
    fn surface_slot(&mut self, key: u32) -> u64;
    fn surface_drop(&mut self, key: u32);
}

#[derive(Default)]
pub struct HeapPages {
    pages: Vec<(u32, Vec<u32>)>,
    surfaces: Vec<(u32, Vec<u32>)>,
}

impl Pages for HeapPages {
    fn create(&mut self, client: u32) -> bool {
        self.pages.retain(|p| p.0 != client);
        self.pages.push((client, alloc::vec![0u32; session::PAGE_WORDS]));
        true
    }
    fn get(&mut self, client: u32) -> Option<&mut [u32]> {
        self.pages.iter_mut().find(|p| p.0 == client).map(|p| p.1.as_mut_slice())
    }
    fn release(&mut self, client: u32) {
        self.pages.retain(|p| p.0 != client);
    }
    fn slot(&mut self, client: u32) -> u64 {
        client as u64
    }
    fn surface_make(&mut self, key: u32, _client: u32, words: usize) -> bool {
        self.surface_drop(key);
        self.surfaces.push((key, alloc::vec![0u32; words]));
        true
    }
    fn surface(&mut self, key: u32) -> Option<&mut [u32]> {
        self.surfaces.iter_mut().find(|p| p.0 == key).map(|p| p.1.as_mut_slice())
    }
    fn surface_slot(&mut self, key: u32) -> u64 {
        1000 + key as u64
    }
    fn surface_drop(&mut self, key: u32) {
        self.surfaces.retain(|p| p.0 != key);
    }
}

struct Client {
    id: u32,
    shell: bool,
    /// The launcher: the home screen's program.
    launcher: bool,
    /// The lock screen: its window takes all input while it is shown, and it may ask for a passphrase to be checked.
    lockscreen: bool,
    /// The Settings app: an app that may also change the system's settings (brightness, the look, Add user).
    settings: bool,
    hello: bool,
}

/// The images a window uploaded.
#[derive(Default)]
struct Pics {
    /// (id, w, h, pixels: shared with the window's layers, see `share_pictures`)
    done: Vec<(u32, i32, i32, alloc::rc::Rc<Vec<u32>>)>,
    /// (id, w, h, pixels so far, a byte left over from a chunk)
    up: Option<(u32, i32, i32, Vec<u32>)>,
}

impl Pics {
    fn pixels(&self) -> usize {
        self.done.iter().map(|d| d.3.len()).sum::<usize>() + self.up.as_ref().map_or(0, |u| u.3.len())
    }
}

impl Images for Pics {
    fn image(&self, id: ImageId) -> Option<ImageRef<'_>> {
        let d = self.done.iter().find(|d| d.0 == id.0)?;
        Some(ImageRef { px: &d.3, w: d.1, h: d.2, stride: d.1 })
    }
}

struct Win {
    /// How many lists it has been given (`op::APP_SHOWN`).
    lists: u32,
    pics: Pics,
    id: u32,
    client: u32,
    num: u8,
    kind: Kind,
    parent: Option<u8>,
    want: (i32, i32),
    /// Where a popup or overlay asked to be (`None`: the default place).
    asked: Option<Rect>,
    rect: Rect,
    title: String,
    frame: Option<Frame>,
    /// Where its list paints Magic itself, and what lies over that which particles keep clear of (`particles`).
    magic: particles::Magic,
    upload: Option<(usize, Vec<u8>)>,
    glass: [Option<(Rect, GlassSpec)>; MAX_GLASS],
    /// A soft shadow under each glass pane (`op::SET_SHADOW`), by the pane's index.
    shadow: [Option<ShadowSpec>; MAX_GLASS],
    frame_wanted: bool,
    stamp: u64,
    /// What the client was last told, to send a CONFIGURE only when it changes.
    told: Option<(i32, i32, u32)>,
    told_focus: bool,
    /// The rectangle of the screen the kept picture covers, when the client named one (then the window's own rectangle is only the part of it that shows, and the window's coordinates start at this one's corner).
    layer_rect: Option<Rect>,
    /// The radius of the bottom corners of what a layer shows (0: square).
    layer_round: i32,
    /// The kept picture is drawn at the window's rectangle, from its top left (see `op::SET_LAYER`, bit 16).
    layer_slide: bool,
    /// A page of the launcher's pager (see `op::SET_PAGE`): its slot and home rectangle, and how far right of home it is slid (`None`: it is an ordinary window).
    page: Option<(u8, Rect)>,
    page_shift: Option<i32>,
    /// Shown fitted into this rectangle of the screen (`op::SET_SCALE`).
    scale: Option<Rect>,
    /// How far its content (text, symbols, images) is faded in its picture (recents' cards: `op::SHOW_APP`), 0 not at all.
    text_fade: u8,
    /// A gesture window that shows over the home screen too (`op::GESTURE_HOME`).
    on_home: bool,
    /// An app window that wants the whole screen (`op::SET_FULLSCREEN`).
    fullscreen: bool,
    /// Its surface (`op::SURFACE`), if it has one.
    surface: Option<Surface>,
    /// Opening and closing: how far an app's or the home screen's window has faded out (0 not at all, 255 gone), and what it was last doing (0 hidden, 1 shown, 2 a recents card).
    veil: u8,
    vstate: u8,
    /// How far its client has faded it (`op::SET_FADE`; 0 not at all, 255 gone).
    fade: u8,
    /// An app window's new page on its way in (`op::TRANSITION`).
    slide: Option<Slide>,
    /// Its picture on the GPU, for the scene path.
    scene: scene::ScenePic,
    /// An app window pulled down (`op::PULL`): from which row, and how far.
    pull: (i32, i32),
    /// The wallpaper is drawn under it (`op::MAGIC_UNDER`).
    magic_under: bool,
}

/// An app window's surface (`op::SURFACE`): its pixels' size, what was last shown (copied out of the shared memory at `SURFACE_SHOW`), where in the window, whether the
/// GPU's picture of it is old, and that picture.
pub(crate) struct Surface {
    pub(crate) size: (i32, i32),
    pub(crate) shown: Vec<u32>,
    pub(crate) dest: Rect,
    pub(crate) fresh: bool,
    pub(crate) pic: Option<u8>,
}

impl Win {
    /// Where the window's own coordinates start on the screen: the corner of its whole picture (`op::SET_LAYER`), else the place it was asked to be at (which may be partly off the screen), else its rectangle's corner.
    fn origin(&self) -> (i32, i32) {
        match (self.layer_rect, self.asked) {
            (Some(l), _) => (l.x, l.y),
            (None, Some(a)) => (a.x, a.y),
            _ => (self.rect.x, self.rect.y),
        }
    }
}

/// What the frames cost since the last [`WindowService::take_stats`].
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    pub frames: u32,
    /// Pixels of window pictures drawn again (and sent to the GPU).
    pub redrawn_px: u64,
}

/// The power key's code (Linux's `KEY_POWER`).
pub const KEY_POWER: u32 = 116;
/// The volume keys' codes (Linux's `KEY_VOLUMEDOWN` and `KEY_VOLUMEUP`): they go to the shell (SystemUI shows the volume), whatever is in front.
pub const KEY_VOLUMEDOWN: u32 = 114;
pub const KEY_VOLUMEUP: u32 = 115;

pub struct WindowService<P: Pages> {
    stats: Stats,
    screen: (i32, i32),
    pages: P,
    clients: Vec<Client>,
    wins: Vec<Win>,
    next_id: u32,
    stamp: u64,
    /// When `animate` last ran (0: never, as in the tests: windows then show and hide at once).
    anim_at: u64,
    /// The tiles leaving home as an app is started.
    wave: Option<wave::Wave>,
    /// The particles: how far they have come (across and down), when they last moved, whether the frame wanted is theirs alone, and their dot's picture.
    particles_way: (i64, i64),
    particles_at: u64,
    /// Until when they hold still, and since when a session's screen has had something to put them on.
    particles_rest: u64,
    particles_since: Option<(u64, usize)>,
    particles_ready: bool,
    /// How far the particles' swaying has got, in hundredths of a millisecond: it goes as fast as they drift.
    particles_sway: u64,
    particles_frame: bool,
    /// The wallpaper's picture (its number, and the colours and moment it was painted for), and when its pools last moved.
    wall_pic: Option<(u8, Option<(u16, u16, u8, u64)>)>,
    wall_at: u64,
    /// How far the pools have drifted (milliseconds at the system's own speed).
    wall_way: u64,
    /// The wallpaper's pixels as last painted (for the colour a particle is over).
    wall_px: Vec<u32>,
    /// The dot's picture and the blur it was drawn with.
    particles_pic: Option<(u8, Option<(u8, u8, u16, u16)>)>,
    /// The time `animate` was last given (ms).
    clock: u64,
    /// The client that has the picture held (`op::HOLD`), and until when at most.
    held: Option<(u32, u64)>,
    focus: Option<u32>,
    /// Which window each finger (or the mouse) went down on: its moves and its end go there.
    capture: Vec<(u8, u32)>,
    /// The window whose shared memory the screen is being copied into (`op::CAPTURE`) and the copy's size.
    grab: Option<(u32, (u32, u32))>,
    hover: Option<u32>,
    /// The scene path's picture ids in use, and pictures to free before the next scene.
    scene_ids: [bool; SCENE_PICS],
    scene_frees: Vec<u8>,
    /// The launch wave's picture of the background, while there is a wave; and whether the scene being made has drawn from it.
    wave_pic: Option<u8>,
    wave_drawn: bool,
    /// The entries that make that picture: put at the scene's start once the windows' fades are done, which are not for it.
    wave_made: Vec<[u32; 8]>,
    /// The shadows' pictures on the GPU (see `scene`).
    shadow_pics: Vec<scene::ShadowPic>,
    /// The screen's brightness (percent) as a shell client last asked for it, and whether the machine has yet to be told (`take_brightness`).
    brightness: u8,
    brightness_new: bool,
    /// The display is off: nothing is drawn, and touches and keys (but the power key and the volume keys) go nowhere.
    screen_off: bool,
    /// Whether the machine has yet to be told (`take_screen`).
    screen_new: bool,
    /// Seconds with nobody at it after which it goes off (0: never), and when somebody last was (0: not yet counted).
    screen_after: u16,
    active_at: u64,
    /// Fingers that came down on a screen that was off, or were on it when it went off: they are nobody's until lifted.
    dead_fingers: Vec<u8>,
    /// A buzz of the vibration motor a client asked for (ms, percent), for the machine to pass on (`take_vibrate`).
    vibrate: Option<(u16, u8)>,
    /// The "USB control" switch as the machine last told it (`op::USB_CONTROL`'s state), and a change it has yet to be given.
    usb: u8,
    usb_want: Option<bool>,
    /// The "Internal storage access" switch (a computer on the cable may see the user's files).
    usb_files: bool,
    /// A change of it that is yet to be kept.
    usb_files_want: Option<bool>,
    /// The time zone (`op::TIME_ZONE`), and a choice of it the machine has yet to keep.
    zone: u16,
    zone_want: Option<u16>,
    /// Whether the time comes from the network (`op::TIME_SET`), and what the machine has yet to do about it.
    time_auto: bool,
    time_want: Vec<(bool, u64)>,
    /// Whether the system log is kept in files, as the session service last told it, and a change it has yet to be given.
    logs: bool,
    logs_want: Option<bool>,
    /// The Settings app asked for a restart into the boot loader, not yet passed to the machine.
    boot_loader_want: bool,
    /// The Settings app asked for a restart (`true`) or a shutdown (`false`), not yet passed to the machine.
    power_want: Option<bool>,
    /// The Settings app asked to delete the user's account (`op::REMOVE_USER`): not yet taken by the OS side.
    remove_want: Option<u32>,
    /// The Settings app asked to sign out (`op::SIGN_OUT`): not yet taken by the OS side.
    sign_out_want: bool,
    /// The battery as the machine last told it (`op::BATTERY`'s two words).
    battery: [u64; 2],
    /// Something changed since the last frame (the first frame, a window, its place, its glass).
    dirty: bool,
    /// The program whose app is in front, as the program manager last said (`Some(None)`: none, the home screen shows); `None` until it first says (then the app window raised last is).
    front: Option<Option<u32>>,
    /// What the shell's bars take at the screen's top and bottom while an app is in front (`op::SET_INSETS`).
    insets: (i32, i32),
    /// What the logged-in account may not do (`child::*`), 0 for anyone but a child.
    limits: u64,
    /// The shell client that said Wi-Fi is connected (`op::NET_STATUS`); none: not connected, or that client is gone.
    online: Option<u32>,
    /// The window with a text field being typed in (`op::INPUT`), and what the shell was last told about the keyboard.
    input: Option<u32>,
    input_told: Option<(InputKind, u16)>,
    /// Which keyboard the window that types wants, and its count of cursor moves.
    input_kind: (InputKind, u16),
    /// Recents' cards (`op::SHOW_APP`): a program (its task), where its app window shows, the corners, and how far its text has faded.
    cards: Vec<(u32, Rect, u8, u8)>,
    /// Programs whose card was swiped away (let go of while wholly above or below the screen): not shown until brought to the front again. They are closing, and are
    /// still the one in front until the program manager has said otherwise.
    dismissed: Vec<u32>,
    /// The system's look (`op::THEME`), and the first half of a new one the shell is sending (`op::SET_THEME`).
    theme: Theme,
    /// The same, as chosen: with high contrast `theme` is what that makes of it.
    look: Theme,
    theme_half: Option<[u64; 2]>,
    /// The session is locked: set when the lock screen locks (its window given a size), cleared only by a passphrase the session service accepted ([`Self::unlock`]).
    /// Kept here, not by the lock screen: a lock screen that stops (a crash, an update) does not unlock the session. While it is locked and no lock window shows,
    /// nothing but the wallpaper is on the screen and nothing gets a touch or a key; a lock screen that comes back is told to lock (Configure state bit 3).
    session_locked: bool,
}

/// A command that draws an app's content, which fades in a recents card: text (label, text, mono), a symbol (a polygon: the toolkit draws the symbols the typeface
/// lacks as polygons, `metallium_window::ui::glyph_bar`) or an image.
/// Text or a symbol drawn as Magic (`Theme::MAGIC_INK`): the wallpaper shows through its shape.
fn is_magic_ink(c: &metallium_draw::Cmd) -> bool {
    use metallium_draw::Cmd;
    matches!(*c, Cmd::Label { color, .. } | Cmd::Text { color, .. } | Cmd::Mono { color, .. } | Cmd::Poly { color, .. } if color == Theme::MAGIC_INK)
}

/// The wallpaper, painted by a window itself (`MAGIC_IMAGE`).
fn is_magic_blit(c: &metallium_draw::Cmd) -> bool {
    matches!(*c, metallium_draw::Cmd::BlitScaled { image, .. } if image.0 == MAGIC_IMAGE)
}

/// `list` with each place it paints the wallpaper filled with `color` instead.
fn magic_left_open(list: &metallium_draw::CommandList, color: u32) -> metallium_draw::CommandList {
    copy_of(list, &metallium_draw::NoImages, 255, &|_| true, None, Some(color))
}

fn is_content(c: &metallium_draw::Cmd) -> bool {
    use metallium_draw::Cmd;
    // (Magic letters are part of the page: they cut it)
    !is_magic_ink(c) && matches!(c, Cmd::Label { .. } | Cmd::Text { .. } | Cmd::Mono { .. } | Cmd::Poly { .. } | Cmd::Blit { .. } | Cmd::BlitScaled { .. })
}

/// `list` without its Magic letters, and those alone (in white, with the clips): see `scene`'s drawing of a picture.
fn but_magic_ink(list: &metallium_draw::CommandList) -> metallium_draw::CommandList {
    magic_ink_split(list, false)
}

fn magic_ink_alone(list: &metallium_draw::CommandList) -> metallium_draw::CommandList {
    magic_ink_split(list, true)
}

fn magic_ink_split(list: &metallium_draw::CommandList, alone: bool) -> metallium_draw::CommandList {
    let white = alone.then_some(0xFF_FFFF);
    copy_of(list, &metallium_draw::NoImages, 255, &|c| is_magic_ink(c) == alone, white, None)
}

/// `list` with its content (see [`is_content`]) `keep` (of 255) as strong as it was, everything else as it is. An image copied as it is (`Blit`, which has no
/// strength) is drawn as the same image scaled to its own size, which does.
fn fade_content(list: &metallium_draw::CommandList, images: &dyn metallium_draw::Images, keep: u32) -> metallium_draw::CommandList {
    part_of(list, images, keep, true, true)
}

/// What of `list` a window's two pictures each hold, when its content has a picture of its own (see `scene::ScenePic::content`): `content` false, all but the
/// content; `base` false, only the content (the clips kept in both).
fn split_part(list: &metallium_draw::CommandList, content: bool) -> metallium_draw::CommandList {
    // (nothing faded: the images are not looked at)
    part_of(list, &metallium_draw::NoImages, 255, !content, content)
}

/// `list`'s commands, the content `keep` (of 255) as strong as it was: only those that are content (`content`), the others (`base`), or both.
fn part_of(list: &metallium_draw::CommandList, images: &dyn metallium_draw::Images, keep: u32, base: bool, content: bool) -> metallium_draw::CommandList {
    copy_of(list, images, keep, &|c| if is_content(c) { content } else { base }, None, None)
}

/// The commands of `list` that `want` says (the clips always), content `keep` (of 255) as strong, its text and shapes in `ink` if there is one.
fn copy_of(list: &metallium_draw::CommandList, images: &dyn metallium_draw::Images, keep: u32, want: &dyn Fn(&metallium_draw::Cmd) -> bool, ink: Option<u32>, open: Option<u32>) -> metallium_draw::CommandList {
    use metallium_draw::Cmd;
    let mut l = metallium_draw::CommandList::with_limit(usize::MAX, usize::MAX);
    let k = |a: u32| a * keep / 255;
    for &c in list.commands() {
        if !matches!(c, Cmd::PushClip(_) | Cmd::PopClip) && !want(&c) {
            continue;
        }
        let _ = match c {
            Cmd::PushClip(r) => l.push_clip(r),
            Cmd::PopClip => l.pop_clip(),
            Cmd::Fill { r, color } => l.fill(r, color),
            Cmd::FillBlend { r, color, alpha } => l.fill_blend(r, color, alpha),
            Cmd::GradientV { r, top, bottom } => l.gradient_v(r, top, bottom),
            Cmd::FillRound { r, radius, color, alpha } => l.fill_round(r, radius, color, alpha),
            Cmd::Shadow { r, radius, layers, strength, offset_y } => l.shadow(r, radius, layers, strength, offset_y),
            Cmd::ShadowColor { r, radius, blur, strength, offset_y, color } => l.shadow_color(r, radius, blur, strength, offset_y, color),
            Cmd::Blit { image, x, y } => match images.image(image) {
                Some(im) if keep < 255 => l.blit_scaled(image, metallium_draw::Rect::new(x, y, im.w.min(im.stride), im.h), 0, keep),
                _ => l.blit(image, x, y),
            },
            Cmd::BlitScaled { image, dst, radius, alpha } => match open.filter(|_| image.0 == MAGIC_IMAGE) {
                Some(color) => l.fill(dst, color),
                None => l.blit_scaled(image, dst, radius, k(alpha)),
            },
            Cmd::Text { x, y, scale, color, alpha, text } => l.text(x, y, scale, ink.unwrap_or(color), k(alpha), list.text_of(text)),
            Cmd::Mono { x, y, percent, color, alpha, text } => l.mono(x, y, percent, ink.unwrap_or(color), k(alpha), list.text_of(text)),
            Cmd::Label { x, y, face, color, alpha, text } => l.label(x, y, face, ink.unwrap_or(color), k(alpha), list.text_of(text)),
            Cmd::Poly { pts, color, alpha } => l.poly(list.points_of(pts), ink.unwrap_or(color), k(alpha)),
            Cmd::Line { a, b, width, color, alpha } => l.line(a, b, width, color, alpha),
            Cmd::Disc { c, r, color, alpha } => l.disc(c, r, color, alpha),
        };
    }
    l
}

/// The shadow under a recents card (the shell's floating panels').
/// How long an app (or the home screen) takes to fade in or out as it opens or closes.
const FADE_MS: u64 = 220;
/// The most of it one step takes. A frame can be late by a lot (a new app's first picture takes some 100 to 250 ms to draw, and the service may have slept since the
/// last step): the fade then takes that much longer instead of jumping.
const FADE_STEP_MS: u64 = 32;

/// How long a page takes to move in (`op::TRANSITION`), and one brought up over the page for a choice (`TRANSITION_RISE`).
const SLIDE_MS: u64 = 250;
const RISE_MS: u64 = 150;
/// How long a page takes to fade in while it rises into place (`TRANSITION_FADE`).
const PAGE_FADE_MS: u64 = 300;
/// The longest an app is held back for the picture it said it would fade in with.
const PAGE_WAIT_MS: u64 = 1500;

/// A page on its way in: which way (`TRANSITION_*`), whether its picture is still to come, how far along it is (milliseconds) and when it was last moved.
#[derive(Clone, Copy)]
pub(crate) struct Slide {
    kind: u64,
    waiting: bool,
    ms: u64,
    last: u64,
    /// An app the launcher started, over nothing but black (home is gone): it is drawn whole, the wallpaper in its open places, and black over it fades away.
    over_black: bool,
}

/// The windows that open and close with a fade.
fn animated(kind: Kind) -> bool {
    matches!(kind, Kind::App | Kind::Home)
}

const CARD_SHADOW: ShadowSpec = ShadowSpec { spread: 34, alpha: 56, dx: 22, dy: 28 };

fn rect_of(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w.max(0), h.max(0))
}

impl<P: Pages> WindowService<P> {
    pub fn new(screen_w: i32, screen_h: i32, pages: P) -> WindowService<P> {
        WindowService {
            stats: Stats::default(),
            screen: (screen_w.max(1), screen_h.max(1)),
            pages,
            clients: Vec::new(),
            wins: Vec::new(),
            next_id: 1,
            stamp: 0,
            anim_at: 0,
            wave: None,
            particles_way: (0, 0),
            particles_at: 0,
            particles_rest: 0,
            particles_since: None,
            particles_ready: false,
            particles_sway: 0,
            particles_frame: false,
            wall_pic: None,
            wall_at: 0,
            wall_way: 0,
            wall_px: Vec::new(),
            particles_pic: None,
            clock: 0,
            held: None,
            focus: None,
            capture: Vec::new(),
            grab: None,
            hover: None,
            scene_ids: [false; SCENE_PICS],
            scene_frees: Vec::new(),
            wave_pic: None,
            wave_drawn: false,
            wave_made: Vec::new(),
            shadow_pics: Vec::new(),
            brightness: 100,
            brightness_new: false,
            screen_off: false,
            screen_new: false,
            screen_after: 0,
            active_at: 0,
            dead_fingers: Vec::new(),
            vibrate: None,
            usb: op::USB_NONE,
            usb_want: None,
            usb_files: false,
            usb_files_want: None,
            zone: 0,
            zone_want: None,
            time_auto: true,
            time_want: Vec::new(),
            logs: false,
            logs_want: None,
            boot_loader_want: false,
            power_want: None,
            remove_want: None,
            sign_out_want: false,
            battery: [0, 0],
            dirty: true,
            front: None,
            insets: (0, 0), limits: 0, online: None,
            input: None,
            input_told: None,
            input_kind: (InputKind::Text, 0),
            cards: Vec::new(),
            dismissed: Vec::new(),
            theme: Theme::default(), look: Theme::default(),
            theme_half: None,
            session_locked: false,
        }
    }

    pub fn take_stats(&mut self) -> Stats {
        core::mem::take(&mut self.stats)
    }

    /// The memory a capture is being copied into (`op::CAPTURE`) and the size of one picture in it.
    pub fn grab_memory(&mut self) -> Option<(&mut [u32], (u32, u32))> {
        let (id, size) = self.grab?;
        self.pages.surface(id).map(|s| (s, size))
    }

    pub fn grabbing(&self) -> bool {
        self.grab.is_some()
    }

    pub fn screen(&self) -> (i32, i32) {
        self.screen
    }

    /// Every connected client (the system checks that their programs still exist and disconnects those that do not).
    pub fn client_ids(&self) -> Vec<u32> {
        self.clients.iter().map(|c| c.id).collect()
    }

    /// Apps and the home screen open and close with a fade: call this about every frame with the time in milliseconds. A window that comes into sight fades in over
    /// [`FADE_MS`], one that goes out of sight fades out (still drawn, not touchable); one that goes into or comes out of a recents card does not fade (the cards move).
    /// What comes in only starts once it has drawn something, and what it replaces stays whole until it is half there, so the wallpaper does not flash between the two.
    /// The home screen comes back at twice the speed, under the app that is fading out. From one app to another there is no fade (two apps' pages over each other can
    /// not be read): the one replaces the other as soon as it has drawn. Whether something is still fading (the next frame is wanted).
    pub fn animate(&mut self, now_ms: u64) -> bool {
        self.clock = now_ms;
        if self.active_at == 0 {
            self.active_at = now_ms.max(1);
        }
        // (a screen recording is somebody at it)
        if self.grabbing() {
            self.active_at = now_ms.max(1);
        }
        if !self.screen_off && self.screen_after != 0 && now_ms.saturating_sub(self.active_at) >= self.screen_after as u64 * 1000 {
            self.sleep_screen(true);
        }
        // (nothing moves on a screen nobody sees)
        if self.screen_off {
            return false;
        }
        // (a launcher that makes no new picture keeps nobody waiting)
        self.animate_particles(now_ms);
        self.animate_wallpaper(now_ms);
        let first = self.anim_at == 0;
        let dt = if first { 0 } else { now_ms.saturating_sub(self.anim_at).min(FADE_STEP_MS) };
        let step = (dt * 255 / FADE_MS) as u8;
        // (the time is taken as gone only once it is enough for a step: called again within the same millisecond, or a few, nothing moves and the time keeps
        // counting from where it did; taking it each time, a caller that asks often never got a step at all)
        if first || step > 0 {
            self.anim_at = now_ms.max(1);
        }
        // the app coming in is not half there yet (or has drawn nothing): what it replaces waits
        // (nor while its page fades in: it is over what it replaces, which stays until the fade is done)
        let wait = self.cards.is_empty() && self.top_app().and_then(|t| self.wins.iter().find(|w| w.id == t)).is_some_and(|w| w.veil >= 128 || w.slide.is_some_and(|s| s.kind == op::TRANSITION_FADE));
        // from one app straight to another (recents, a launch over an app): no fade
        let top = self.top_app().filter(|_| self.cards.is_empty());
        let drawn = top.is_some_and(|t| self.wins.iter().any(|w| w.id == t && w.frame.is_some()));
        let switching = top.is_some_and(|t| self.wins.iter().any(|w| w.kind == Kind::App && w.id != t && w.vstate == 1 && !self.is_shown(w)));
        // (before the fades: an app it lets in has its own from this frame on)
        let waving = self.animate_wave(now_ms, FADE_STEP_MS);
        let mut moving = false;
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            if !animated(w.kind) {
                continue;
            }
            let cur = if self.card_of(w).is_some() || (w.kind == Kind::Home && self.home_card().is_some()) {
                2
            } else if self.is_shown(w) {
                1
            } else {
                0
            };
            let (prev, v) = (w.vstate, w.veil);
            let app = switching && w.kind == Kind::App;
            // (the one going stays until the one coming has something to show)
            if app && cur == 0 && prev == 1 && !drawn {
                continue;
            }
            let nv = match (cur, prev) {
                // (windows there from the start, and any move to or from a card: at once)
                _ if first => if cur == 0 { 255 } else { 0 },
                (2, _) | (1, 2) => 0,
                (0, 2) => 255,
                // (a locked session is gone at once: nothing of it fades out under the lock screen, whose Magic is open to what lies under)
                (0, _) if self.session_locked => 255,
                (1, _) if w.frame.is_none() => v,
                // (an app the launcher started is not there until home's tiles are gone)
                (1, _) if w.kind == Kind::App && self.wave_holds() => 255,
                (1, _) if app => 0,
                // (the page's own fade is the only one: see `slide_fade`)
                (1, _) if w.slide.is_some_and(|s| s.kind == op::TRANSITION_FADE) => 0,
                (0, 1) if app => 255,
                (1, _) => v.saturating_sub(if w.kind == Kind::Home { step.saturating_mul(2) } else { step }),
                _ if wait => v,
                _ => v.saturating_add(step),
            };
            let w = &mut self.wins[i];
            w.vstate = cur;
            if nv != v {
                w.veil = nv;
                self.dirty = true;
            }
            // (one that waits asks for no frames: the app it waits for draws, and that brings the next step)
            moving |= nv != v || (step == 0 && v != if cur == 0 { 255 } else { 0 } && !(cur == 0 && wait) && !(cur == 1 && w.frame.is_none()));
        }
        let moving = self.animate_slides(now_ms) || moving || waving;
        // (a frame with something else on the move is not the background's alone)
        if moving {
            self.particles_frame = false;
        }
        moving
    }

    /// How long a page of `kind` is on its way.
    fn transition_ms(kind: u64) -> u64 {
        match kind {
            op::TRANSITION_FADE => PAGE_FADE_MS,
            op::TRANSITION_RISE => RISE_MS,
            _ => SLIDE_MS,
        }
    }

    /// Move the pages that are on their way in: whether any still is.
    fn animate_slides(&mut self, now_ms: u64) -> bool {
        let mut moving = false;
        for i in 0..self.wins.len() {
            let Some(mut s) = self.wins[i].slide else { continue };
            if s.waiting {
                // (an app held back for a picture that does not come is shown as it was after a while)
                if s.kind == op::TRANSITION_FADE && self.is_shown(&self.wins[i]) {
                    s.ms += if s.last == 0 { 0 } else { now_ms.saturating_sub(s.last).min(FADE_STEP_MS) };
                    s.last = now_ms.max(1);
                    self.wins[i].slide = (s.ms < PAGE_WAIT_MS).then_some(s);
                    self.dirty |= s.ms >= PAGE_WAIT_MS;
                    moving = true;
                }
                continue;
            }
            // (a late frame makes the move longer, not a jump, as the fades)
            s.ms += if s.last == 0 { 0 } else { now_ms.saturating_sub(s.last).min(FADE_STEP_MS) };
            s.last = now_ms.max(1);
            let over = s.ms >= Self::transition_ms(s.kind) || !self.is_shown(&self.wins[i]);
            self.wins[i].slide = (!over).then_some(s);
            self.dirty = true;
            moving |= !over;
        }
        moving
    }

    /// How far from its place window `i` is drawn, its page (or its app's) moving in. Not in recents, where the cards say where things are.
    pub(crate) fn slide_offset(&self, i: usize) -> (i32, i32) {
        let w = &self.wins[i];
        let app = if w.kind == Kind::App { Some(w) } else { self.app_under(w) };
        let Some(s) = app.and_then(|a| a.slide).filter(|s| !s.waiting && self.cards.is_empty()) else { return (0, 0) };
        // (quick at first, gentle as it arrives: what is left of the way, squared)
        let whole = Self::transition_ms(s.kind);
        let left = whole.saturating_sub(s.ms) as i64;
        let part = |way: i32| (way as i64 * left * left / (whole * whole) as i64) as i32;
        match s.kind {
            op::TRANSITION_FORWARD => (part(self.screen.0 / 4), 0),
            op::TRANSITION_BACK => (-part(self.screen.0 / 4), 0),
            // (it rises a little as it fades in)
            op::TRANSITION_FADE => (0, part(self.screen.1 / 24)),
            _ => (0, part(self.screen.1 / 8)),
        }
    }

    /// Whether window `i`'s page (or its app's) comes with `TRANSITION_FADE`: over what was there, so nothing is put behind it.
    pub(crate) fn fading(&self, i: usize) -> bool {
        let w = &self.wins[i];
        let app = if w.kind == Kind::App { Some(w) } else { self.app_under(w) };
        app.and_then(|a| a.slide).is_some_and(|s| s.kind == op::TRANSITION_FADE)
    }

    /// How much of window `i` is still to fade in (out of 255), its page (or its app's) coming with `TRANSITION_FADE`.
    pub(crate) fn slide_fade(&self, i: usize) -> u8 {
        let w = &self.wins[i];
        let app = if w.kind == Kind::App { Some(w) } else { self.app_under(w) };
        let Some(s) = app.and_then(|a| a.slide).filter(|s| s.kind == op::TRANSITION_FADE && self.cards.is_empty()) else { return 0 };
        if s.over_black {
            return 0; // (not see-through: see `black_over`)
        }
        if s.waiting {
            return 255; // (not shown at all until its new picture is there)
        }
        Self::still_to_come(s.ms)
    }

    /// What is left of a page's fade after `ms`, out of 255.
    fn still_to_come(ms: u64) -> u8 {
        // (gently at both ends, evenly between: what is left of the way, smoothed)
        let left = PAGE_FADE_MS.saturating_sub(ms);
        (255 * left * left * (3 * PAGE_FADE_MS - 2 * left) / (PAGE_FADE_MS * PAGE_FADE_MS * PAGE_FADE_MS)) as u8
    }

    /// The app window `i` that fades up from black, and how much black is still over it.
    pub(crate) fn black_over(&self, i: usize) -> Option<(u32, u8)> {
        let w = &self.wins[i];
        let s = w.slide.filter(|s| w.kind == Kind::App && s.over_black && self.cards.is_empty())?;
        Some((w.id, Self::still_to_come(s.ms)))
    }

    /// The app window a popup of it belongs to (a menu, or a part of the app that scrolls): it opens and closes with that window.
    fn app_under(&self, w: &Win) -> Option<&Win> {
        let p = w.parent.filter(|_| w.kind == Kind::Popup)?;
        self.wins.iter().find(|x| x.client == w.client && x.num == p && x.kind == Kind::App)
    }

    /// Every client that has an app window, and whether any of them is on the screen (in front, or a card in recents): what `hibernate` decides on.
    pub fn app_visibility(&self) -> Vec<(u32, bool)> {
        let mut v: Vec<(u32, bool)> = Vec::new();
        for w in self.wins.iter().filter(|w| w.kind == Kind::App) {
            let shown = self.is_shown(w);
            match v.iter_mut().find(|e| e.0 == w.client) {
                Some(e) => e.1 |= shown,
                None => v.push((w.client, shown)),
            }
        }
        v
    }

    pub fn is_connected(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client)
    }

    /// Draw a frame again even though nothing changed (the buffer it was in cannot be trusted).
    pub fn damage_all(&mut self) {
        self.dirty = true;
    }

    /// The pictures the windows had are gone (the GPU was given up: frames are drawn by another [`SceneGpu`] from now on): each is made and drawn again for the next frame.
    pub fn scene_lost(&mut self) {
        for w in &mut self.wins {
            w.scene = scene::ScenePic::default();
            if let Some(s) = w.surface.as_mut() {
                s.pic = None;
                s.fresh = true;
            }
        }
        self.scene_ids = [false; SCENE_PICS];
        self.scene_frees.clear();
        self.wave_pic = None;
        self.shadow_pics.clear();
        self.particles_pic = None;
        self.wall_pic = None;
        self.dirty = true;
    }

    /// A brightness a shell client set since the last call (percent): the machine passes it to the display (the latest only: a slider's drag sends many).
    /// The system's look as `Theme::pack`'s words (what the session service keeps for the login screen).
    pub fn theme_words(&self) -> [u64; 4] {
        self.look.pack()
    }

    /// A change of the "USB control" switch the Settings app asked for, for the machine to make.
    /// The Settings app asked to delete the user's account (once: taking it clears it).
    pub fn take_remove_user(&mut self) -> Option<u32> {
        self.remove_want.take()
    }

    /// The Settings app asked to sign out (once).
    pub fn take_sign_out(&mut self) -> bool {
        core::mem::take(&mut self.sign_out_want)
    }

    /// Whether a computer on the cable may see the user's files now: the switch is on and the session is not locked.
    pub fn usb_files_allowed(&self) -> bool {
        self.usb_files && !self.session_locked
    }

    /// Nobody is logged in: the switch is off again.
    pub fn end_usb_files(&mut self) {
        self.usb_files = false;
        self.usb_files_want = None;
    }

    /// The switch as it was kept for the user who logged in.
    pub fn load_usb_files(&mut self, on: bool) {
        self.usb_files = on;
    }

    pub fn take_usb_files(&mut self) -> Option<bool> {
        self.usb_files_want.take()
    }

    pub fn take_boot_loader(&mut self) -> bool {
        core::mem::take(&mut self.boot_loader_want)
    }

    /// A restart (`true`) or a shutdown (`false`) asked for, once.
    pub fn take_power(&mut self) -> Option<bool> {
        self.power_want.take()
    }

    /// What the session service remembers of "Enable logs".
    pub fn load_logs(&mut self, on: bool) {
        self.logs = on;
    }

    /// A change of it asked for, once.
    pub fn take_logs(&mut self) -> Option<bool> {
        self.logs_want.take()
    }

    pub fn take_usb_control(&mut self) -> Option<bool> {
        self.usb_want.take()
    }

    /// What the machine says of its "USB control" switch (`None`: it has none).
    pub fn set_usb_control(&mut self, on: Option<bool>) {
        self.usb = on.map_or(op::USB_NONE, |v| v as u8);
    }

    /// `new` is the system's look: kept as chosen (what programs are told), drawn as it takes effect, its text size this program's too.
    fn use_theme(&mut self, new: Theme) {
        self.look = new;
        self.theme = new.effective();
        metallium_draw_soft::set_text_scale(new.text_percent());
    }

    /// A new look from the shell or Settings.
    fn set_look(&mut self, new: Theme) {
        self.use_theme(new);
        // (every window is told again: the apps draw with the new look; their glass follows in `relayout`)
        for x in &mut self.wins {
            x.told = None;
        }
        self.dirty = true;
        self.relayout();
    }

    /// The machine's time zone, as kept (the programs are told again when it is another).
    pub fn load_zone(&mut self, zone: u16) {
        if zone == self.zone {
            return;
        }
        self.zone = zone;
        for x in &mut self.wins {
            x.told = None;
        }
        self.dirty = true;
        self.relayout();
    }

    pub fn zone(&self) -> u16 {
        self.zone
    }

    /// A zone chosen in Settings since the last call: the machine keeps it.
    pub fn take_zone(&mut self) -> Option<u16> {
        self.zone_want.take()
    }

    /// Whether the time comes from the network, as kept.
    pub fn load_time_auto(&mut self, auto: bool) {
        self.time_auto = auto;
    }

    /// What was asked of the clock since the last call, in order: `(false, auto)` the switch, `(true, seconds)` a time set by hand.
    pub fn take_time_wants(&mut self) -> Vec<(bool, u64)> {
        core::mem::take(&mut self.time_want)
    }

    /// Take a look kept from before (the login screen shows it before anybody has set one).
    pub fn load_theme(&mut self, w: [u64; 4]) {
        self.use_theme(Theme::unpack(w));
        for x in &mut self.wins {
            x.told = None;
        }
        self.dirty = true;
        self.relayout();
    }

    /// The display to switch since the last call: `true` on, `false` off.
    pub fn take_screen(&mut self) -> Option<bool> {
        core::mem::take(&mut self.screen_new).then_some(!self.screen_off)
    }

    pub fn screen_is_off(&self) -> bool {
        self.screen_off
    }

    /// See `op::SCREEN_TIMEOUT`: 0 for never, which is what a new service has.
    pub fn set_screen_timeout(&mut self, seconds: u16) {
        self.screen_after = seconds;
        self.active_at = self.clock.max(1);
    }

    /// The display comes on (the power key; this screen coming to the front).
    pub fn wake(&mut self) {
        self.active_at = self.clock.max(1);
        if !core::mem::take(&mut self.screen_off) {
            return;
        }
        self.screen_new = true;
        self.damage_all();
    }

    /// The display goes off. `lock`: the lock screen is told, as by the power key (which has told it itself): it locks, and one that is up already puts its
    /// cover back.
    fn sleep_screen(&mut self, lock: bool) {
        if lock {
            if let Some((client, num)) = self.wins.iter().find(|w| w.kind == Kind::Lock).map(|w| (w.client, w.num)) {
                self.push_event(client, Event::Key { window: num, code: KEY_POWER, down: true, mods: 0 });
            }
        }
        for (finger, win) in core::mem::take(&mut self.capture) {
            self.deliver_pointer(win, finger, Phase::Cancel, 0, 0);
            self.dead_fingers.push(finger);
        }
        self.screen_off = true;
        self.screen_new = true;
    }

    pub fn take_brightness(&mut self) -> Option<u8> {
        core::mem::take(&mut self.brightness_new).then_some(self.brightness)
    }

    /// A buzz a client asked for since the last call (ms, percent): the machine passes it to its vibration motor.
    /// What the input driver's `POWER_STATUS` answered.
    pub fn set_battery(&mut self, w: [u64; 3]) {
        self.battery = [w[0], (w[1] & 0xFFFF_FFFF) | (w[2] & 0xFFFF) << 32];
    }

    pub fn set_limits(&mut self, bits: u64) {
        self.limits = bits;
    }

    /// Whether `client` is the Settings app.
    pub fn is_settings(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client && c.settings)
    }

    /// Whether Wi-Fi is connected, as the shell last said.
    pub fn online(&self) -> bool {
        self.online.is_some()
    }

    pub fn take_vibrate(&mut self) -> Option<(u16, u8)> {
        self.vibrate.take()
    }

    pub fn pages(&mut self) -> &mut P {
        &mut self.pages
    }

    /// The screen changed size (rotation, a folded phone): everything is placed and drawn again.
    pub fn resize(&mut self, w: i32, h: i32) {
        self.screen = (w.max(1), h.max(1));
        self.dirty = true;
        self.relayout();
    }

    // ---- clients ----

    /// A program appeared. False: too many clients, or no memory for its page.
    pub fn connect(&mut self, client: u32, shell: bool) -> bool {
        if self.clients.iter().any(|c| c.id == client) {
            return true;
        }
        if self.clients.len() >= MAX_CLIENTS || !self.pages.create(client) {
            return false;
        }
        self.clients.push(Client { id: client, shell, launcher: false, lockscreen: false, settings: false, hello: false });
        true
    }

    /// The program manager says whether a client is a shell client; a client that loses it loses its system windows.
    pub fn set_shell(&mut self, client: u32, shell: bool) {
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
            c.shell = shell;
        }
        if !shell {
            self.prune(client);
        }
    }

    /// The program manager says whether a client is the launcher (the home screen); one that loses it loses the windows only it may have.
    pub fn set_launcher(&mut self, client: u32, launcher: bool) {
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
            c.launcher = launcher;
        }
        if !launcher {
            self.prune(client);
        }
    }

    /// The program manager says whether a client is the lock screen.
    pub fn set_lockscreen(&mut self, client: u32, lockscreen: bool) {
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
            c.lockscreen = lockscreen;
        }
        if !lockscreen {
            self.prune(client);
        }
    }

    /// A system overlay that takes the screen over from what the user was doing: one of a client that is neither the shell nor the launcher (which see to their
    /// own). Any such window is closed by back, home and recents, and is told what the bars take, so that a new one needs nothing of its own for either.
    fn takes_over(&self, w: &Win) -> bool {
        w.kind == Kind::Overlay && !self.is_launcher(w.client) && !self.clients.iter().any(|c| c.id == w.client && c.shell)
    }

    /// Ask what shows over the session to close (`true` if anything does).
    fn close_forms(&mut self) -> bool {
        let shown: Vec<(u32, u8)> = self.wins.iter().filter(|w| self.takes_over(w) && !w.rect.is_empty()).map(|w| (w.client, w.num)).collect();
        for &(client, window) in &shown {
            self.push_event(client, Event::Close { window });
        }
        !shown.is_empty()
    }

    /// The program manager says which program's app is in front (`None`: none, the home screen shows). Only its app windows are shown from now on, and its window raised last has the keys.
    pub fn set_front(&mut self, client: Option<u32>) {
        // (going somewhere else, home say, leaves the lock screen's form)
        if self.front != Some(client) {
            self.close_forms();
        }
        self.front = Some(client);
        self.dismissed.retain(|&c| Some(c) != client);
        self.focus = None; // (the old front's window, still there but hidden, must not keep the keys: relayout gives them to the new one)
        self.relayout();
    }

    /// Which program's app is in front (`None` when none is or the manager has not said).
    pub fn front(&self) -> Option<u32> {
        self.front.flatten()
    }

    /// Whether `client` is the lock screen (the machine checks this before it checks a passphrase for it).
    /// Whether `client` is a shell client (SystemUI).
    pub fn is_shell(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client && c.shell)
    }

    /// The program manager says whether a client is the Settings app.
    pub fn set_settings(&mut self, client: u32, settings: bool) {
        if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
            c.settings = settings;
        }
    }

    /// Whether `client` may use the settings requests: a shell client (SystemUI) or the Settings app.
    pub fn may_set(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client && (c.shell || c.settings))
    }

    pub fn is_lockscreen(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client && c.lockscreen)
    }

    /// Drop the windows of `client` of a kind it may no longer have.
    fn prune(&mut self, client: u32) {
        let (shell, launcher, lock) = self.clients.iter().find(|c| c.id == client).map_or((false, false, false), |c| (c.shell, c.launcher, c.lockscreen));
        let ids: Vec<u32> = self.wins.iter().filter(|w| w.client == client && !w.kind.allowed(shell, launcher, lock)).map(|w| w.id).collect();
        for id in ids {
            self.remove_window(id);
        }
        self.relayout();
    }

    /// A program ended: its windows go.
    pub fn disconnect(&mut self, client: u32) {
        let ids: Vec<u32> = self.wins.iter().filter(|w| w.client == client).map(|w| w.id).collect();
        for id in ids {
            self.remove_window(id);
        }
        self.clients.retain(|c| c.id != client);
        self.online = self.online.filter(|&c| c != client);
        self.dismissed.retain(|&c| c != client); // (a program started later may get the same number)
        self.pages.release(client);
        self.relayout();
    }

    // ---- requests ----

    /// One request from `client`: the answer's three words.
    pub fn request(&mut self, client: u32, w: [u64; 3]) -> [u64; 3] {
        let (op, window, arg) = split0(w[0]);
        let Some(ci) = self.clients.iter().position(|c| c.id == client) else { return [E_PERM, 0, 0] };
        if op >= op::MGR_FIRST {
            return [E_PERM, 0, 0]; // (the manager's calls are the glue's business: it checks who is asking)
        }
        if op == op::HELLO {
            if arg as u32 != VERSION {
                return [E_INVAL, VERSION as u64, 0];
            }
            self.clients[ci].hello = true;
            let (sw, sh) = self.screen;
            let slot = self.pages.slot(client);
            if (slot as i64) < 0 {
                return [E_NOSPC, 0, 0];
            }
            return [0, slot, size_word(sw as u32, sh as u32)];
        }
        if !self.clients[ci].hello {
            return [E_PERM, 0, 0];
        }
        if op == op::BYE {
            let ids: Vec<u32> = self.wins.iter().filter(|x| x.client == client).map(|x| x.id).collect();
            for id in ids {
                self.remove_window(id);
            }
            self.relayout();
            return [0, 0, 0];
        }
        if window as usize >= MAX_WINDOWS {
            return [E_INVAL, 0, 0];
        }
        let num = window as u8;
        let (shell, launcher, lock) = (self.clients[ci].shell, self.clients[ci].launcher, self.clients[ci].lockscreen);
        let r = match op {
            op::CREATE => return self.create(client, (shell, launcher, lock), num, arg, w[1], w[2]),
            _ => (),
        };
        let _ = r;
        if op == op::BACK {
            if !shell {
                return [E_PERM, 0, 0];
            }
            // (the lock screen's form, Add child account, lies over everything: back closes it)
            if self.close_forms() {
                return [0, 0, 0];
            }
            // (no app in front: back is the home screen's, which closes what is open over it, the app drawer)
            let Some(top) = self.top_app().or_else(|| self.wins.iter().find(|w| w.kind == Kind::Home && self.is_launcher(w.client)).map(|w| w.id)) else { return [E_NOENT, 0, 0] };
            let Some((c, n)) = self.wins.iter().find(|w| w.id == top).map(|w| (w.client, w.num)) else { return [E_NOENT, 0, 0] };
            self.push_event(c, Event::Close { window: n });
            return [0, 0, 0];
        }
        if op == op::THEME {
            let w4 = self.look.pack();
            return match arg {
                0 => [0, w4[0], w4[1]],
                1 => [0, w4[2], w4[3]],
                _ => [E_INVAL, 0, 0],
            };
        }
        if op == op::TIME_ZONE {
            return match arg {
                0 => [0, self.zone as u64, 0],
                1 => {
                    if !self.clients[ci].settings || self.session_locked || w[1] > u16::MAX as u64 {
                        return [E_PERM, 0, 0];
                    }
                    self.load_zone(w[1] as u16);
                    self.zone_want = Some(self.zone);
                    [0, 0, 0]
                }
                _ => [E_INVAL, 0, 0],
            };
        }
        if op == op::TIME_SET {
            if !self.clients[ci].settings {
                return [E_PERM, 0, 0];
            }
            return match arg {
                0 => [0, self.time_auto as u64, 0],
                1 | 2 if self.session_locked => [E_PERM, 0, 0],
                1 if w[1] <= 1 => {
                    self.time_auto = w[1] == 1;
                    self.time_want.push((false, w[1]));
                    [0, 0, 0]
                }
                // (by hand only, and a time the clock can be set to: 2024 to 2100)
                2 if !self.time_auto && (1_704_067_200..4_102_444_800).contains(&w[1]) => {
                    self.time_want.push((true, w[1]));
                    [0, 0, 0]
                }
                _ => [E_INVAL, 0, 0],
            };
        }
        if op == op::SET_THEME {
            if !(shell || self.clients[ci].settings) {
                return [E_PERM, 0, 0];
            }
            match (arg, self.theme_half.take()) {
                (0, _) => self.theme_half = Some([w[1], w[2]]),
                (1, Some(first)) => {
                    self.set_look(Theme::unpack([first[0], first[1], w[1], w[2]]));
                }
                _ => return [E_INVAL, 0, 0],
            }
            return [0, 0, 0];
        }
        if op == op::SHOW_APP {
            if !shell {
                return [E_PERM, 0, 0];
            }
            let task = ((arg >> 16) & 0xFF_FFFF) as u32;
            if arg & 1 == 0 {
                if task == 0 {
                    self.cards.clear();
                } else {
                    let off = |r: Rect| r.y >= self.screen.1 || r.bottom() <= 0;
                    if self.cards.iter().any(|c| c.0 == task && off(c.1)) {
                        self.dismissed.push(task);
                    }
                    self.cards.retain(|c| c.0 != task);
                }
            } else {
                // (recents opens: the form goes)
                self.close_forms();
                let (x, y) = split_pos(w[1]);
                let (cw, ch) = split_size(w[2]);
                if task == 0 || cw == 0 || ch == 0 {
                    return [E_INVAL, 0, 0];
                }
                let card = (task, rect_of(x, y, cw as i32, ch as i32), (arg >> 8) as u8, (w[2] >> 32) as u8);
                match self.cards.iter_mut().find(|c| c.0 == task) {
                    Some(c) => *c = card,
                    None => self.cards.push(card),
                }
            }
            self.dirty = true;
            self.relayout();
            self.apply_fades();
            return [0, 0, 0];
        }
        if op == op::TYPE {
            if !shell {
                return [E_PERM, 0, 0];
            }
            let Some(target) = self.input_window() else { return [E_INVAL, 0, 0] };
            let (code, down, mods) = (w[1] as u32, w[2] & 1 != 0, (w[2] >> 8) as u32);
            if let Some(x) = self.wins.iter().find(|x| x.id == target) {
                let (client, num) = (x.client, x.num);
                self.push_event(client, Event::Key { window: num, code, down, mods });
            }
            return [0, 0, 0];
        }
        if op == op::NET_STATUS {
            if !shell {
                return [E_PERM, 0, 0];
            }
            self.online = (w[1] != 0).then_some(self.clients[ci].id);
            return [0, 0, 0];
        }
        if op == op::SET_INSETS {
            if !shell {
                return [E_PERM, 0, 0];
            }
            let (t, b) = split_size(w[1]);
            let (t, b) = ((t as i32).min(self.screen.1 / 4), (b as i32).min(self.screen.1 / 4));
            if (t, b) != self.insets {
                self.insets = (t, b);
                self.relayout();
            }
            return [0, 0, 0];
        }
        if op == op::USB_CONTROL {
            // (the Settings app alone: not the shell, no other app)
            if !self.clients[ci].settings {
                return [E_PERM, 0, 0];
            }
            // (a child without Developer options: nothing on that page is to be had, not from another way in either)
            if self.limits & metallium_window_proto::child::DEVELOPER != 0 && matches!(arg, 0 | 1 | 6..=10) {
                return [E_PERM, 0, 0];
            }
            if arg == 7 || arg == 8 {
                if self.session_locked {
                    return [E_PERM, 0, 0];
                }
                self.power_want = Some(arg == 7);
                return [0, 0, 0];
            }
            if arg == 6 {
                if self.usb == op::USB_NONE || self.session_locked {
                    return [E_PERM, 0, 0];
                }
                self.boot_loader_want = true;
                return [0, 0, 0];
            }
            if (9..=11).contains(&arg) {
                // (kept where there is a log to keep: the same machines that have the cable)
                if self.usb == op::USB_NONE {
                    return [0, op::USB_NONE as u64, 0];
                }
                if arg < 11 && !self.session_locked {
                    self.logs = arg == 10;
                    self.logs_want = Some(self.logs);
                }
                return [0, self.logs as u64, 0];
            }
            if (3..=5).contains(&arg) {
                if self.usb == op::USB_NONE {
                    return [0, op::USB_NONE as u64, 0];
                }
                // (not turned on behind a lock)
                if arg < 5 && !self.session_locked {
                    self.usb_files = arg == 4;
                    self.usb_files_want = Some(self.usb_files);
                }
                return [0, self.usb_files as u64, 0];
            }
            if arg < 2 && self.usb != op::USB_NONE {
                self.usb = arg as u8;
                self.usb_want = Some(arg == 1);
            }
            return [0, self.usb as u64, 0];
        }
        if op == op::REMOVE_USER || op == op::SIGN_OUT {
            // (the Settings app alone, and not behind a lock: the screen that asks for the passphrase is shown by the OS side)
            if !self.clients[ci].settings || self.session_locked {
                return [E_PERM, 0, 0];
            }
            if op == op::SIGN_OUT {
                self.sign_out_want = true;
            } else {
                self.remove_want = Some(arg as u32);
            }
            return [0, 0, 0];
        }
        if op == op::BATTERY {
            return [0, self.battery[0], self.battery[1]];
        }
        if op == op::APP_SHOWN {
            return if shell { [0, self.app_shown(), 0] } else { [E_PERM, 0, 0] };
        }
        if op == op::VIBRATE {
            // (no window: the machine's motor; only a client that has a window, the shell always)
            if !shell && !self.wins.iter().any(|x| x.client == self.clients[ci].id) {
                return [E_PERM, 0, 0];
            }
            let (ms, pct) = (w[1].clamp(1, MAX_VIBRATE_MS), w[2].clamp(1, 100));
            self.vibrate = Some((ms as u16, pct as u8));
            return [0, 0, 0];
        }
        if op == op::BRIGHTNESS {
            // (no window: the screen's)
            if !(shell || self.clients[ci].settings) {
                return [E_PERM, 0, 0];
            }
            if arg >> 8 & 1 != 0 {
                let p = (arg & 0xFF).min(100) as u8;
                if p != self.brightness {
                    self.brightness = p;
                    self.brightness_new = true;
                }
                if !shell && arg >> 9 & 1 == 0 {
                    // (the Settings app set it, and its finger is off the slider: the shell's windows are told again, so that its slider follows and it keeps the
                    // brightness for the next boot)
                    let shells: Vec<u32> = self.clients.iter().filter(|c| c.shell).map(|c| c.id).collect();
                    for x in self.wins.iter_mut().filter(|x| shells.contains(&x.client)) {
                        x.told = None;
                    }
                    self.relayout();
                }
            }
            return [0, self.brightness as u64, 0];
        }
        if op == op::SCREEN_TIMEOUT {
            if !(shell || self.clients[ci].settings) {
                return [E_PERM, 0, 0];
            }
            if arg >> 15 & 1 != 0 && (arg & 0x7FFF) as u16 != self.screen_after {
                self.set_screen_timeout((arg & 0x7FFF) as u16);
                // (the shell is told, so that it keeps it for the next boot)
                let shells: Vec<u32> = self.clients.iter().filter(|c| c.shell).map(|c| c.id).collect();
                for x in self.wins.iter_mut().filter(|x| shells.contains(&x.client)) {
                    x.told = None;
                }
                self.relayout();
            }
            return [0, self.screen_after as u64, 0];
        }
        let Some(wi) = self.wins.iter().position(|x| x.client == client && x.num == num) else { return [E_NOENT, 0, 0] };
        match op {
            op::DESTROY => {
                let id = self.wins[wi].id;
                self.remove_window(id);
                self.relayout();
                [0, 0, 0]
            }
            op::SET_TITLE => {
                let n = (arg as usize).min(MAX_TITLE);
                let mut buf = [0u8; MAX_TITLE];
                let page = self.pages.get(client);
                let got = page.map_or(0, |p| ring::scratch_read(p, n, &mut buf));
                match core::str::from_utf8(&buf[..got]) {
                    Ok(s) if arg as usize <= MAX_TITLE => {
                        self.wins[wi].title = String::from(s);
                        [0, 0, 0]
                    }
                    _ => [E_INVAL, 0, 0],
                }
            }
            op::SET_RECT => {
                if !matches!(self.wins[wi].kind, Kind::Popup | Kind::Overlay | Kind::Home | Kind::Lock | Kind::Gesture | Kind::Keyboard) {
                    return [0, 0, 0]; // (apps and the wallpaper are placed by the service)
                }
                let (x, y) = split_pos(w[1]);
                let (ww, hh) = split_size(w[2]);
                let r = rect_of(x, y, ww as i32, hh as i32);
                // (the lock window: shown is locking the session; it goes only after the passphrase was accepted)
                if self.wins[wi].kind == Kind::Lock {
                    if r.intersect(&Rect::new(0, 0, self.screen.0, self.screen.1)).is_empty() {
                        if self.session_locked {
                            return [E_PERM, 0, 0];
                        }
                    } else {
                        self.session_locked = true;
                    }
                }
                // (one of the shell's overlays hidden at no size and shown again comes on top: the dropdown is made early and kept, and recents' overlay, made
                // later, would else lie over it)
                if shell && self.wins[wi].kind == Kind::Overlay && self.wins[wi].asked.is_some_and(|a| a.is_empty()) && !r.is_empty() {
                    self.stamp += 1;
                    self.wins[wi].stamp = self.stamp;
                }
                self.wins[wi].asked = Some(r);
                self.relayout();
                [0, 0, 0]
            }
            op::LIST_BEGIN => {
                if arg == 0 || arg as usize > MAX_LIST_BYTES {
                    self.wins[wi].upload = None;
                    return [E_INVAL, 0, 0];
                }
                self.wins[wi].upload = Some((arg as usize, Vec::new()));
                [0, 0, 0]
            }
            op::LIST_CHUNK => {
                let n = arg as usize;
                if n == 0 || n > session::SCRATCH_BYTES {
                    return [E_INVAL, 0, 0];
                }
                let mut buf = alloc::vec![0u8; n];
                let got = self.pages.get(client).map_or(0, |p| ring::scratch_read(p, n, &mut buf));
                let Some((total, data)) = self.wins[wi].upload.as_mut() else { return [E_INVAL, 0, 0] };
                if got != n || data.len() + n > *total {
                    self.wins[wi].upload = None;
                    return [E_INVAL, 0, 0];
                }
                data.extend_from_slice(&buf);
                [0, 0, 0]
            }
            op::LIST_COMMIT => {
                let Some((total, data)) = self.wins[wi].upload.take() else { return [E_INVAL, 0, 0] };
                if data.len() != total {
                    return [E_INVAL, 0, 0];
                }
                self.show(wi, &data, arg & COMMIT_FRAME != 0)
            }
            op::LIST_ONE => {
                let n = (arg >> 8) as usize;
                if n == 0 || n > session::SCRATCH_BYTES {
                    return [E_INVAL, 0, 0];
                }
                let mut buf = alloc::vec![0u8; n];
                let got = self.pages.get(client).map_or(0, |p| ring::scratch_read(p, n, &mut buf));
                if got != n {
                    return [E_INVAL, 0, 0];
                }
                self.show(wi, &buf, arg & COMMIT_FRAME != 0)
            }
            op::IMAGE_BEGIN => {
                let (iw, ih) = (w[1] as i64, w[2] as i64);
                self.wins[wi].pics.up = None;
                let n = iw.saturating_mul(ih);
                let held = self.wins[wi].pics.pixels();
                if iw <= 0 || ih <= 0 || iw > 8192 || ih > 8192 || n as usize + held > MAX_IMAGE_PIXELS {
                    return [E_NOSPC, 0, 0];
                }
                self.wins[wi].pics.up = Some((arg as u32, iw as i32, ih as i32, Vec::with_capacity(n as usize)));
                [0, 0, 0]
            }
            op::IMAGE_CHUNK => {
                let n = arg as usize;
                if n == 0 || n % 4 != 0 || n > session::SCRATCH_BYTES {
                    return [E_INVAL, 0, 0];
                }
                let mut buf = alloc::vec![0u8; n];
                let got = self.pages.get(client).map_or(0, |p| ring::scratch_read(p, n, &mut buf));
                let Some(up) = self.wins[wi].pics.up.as_mut() else { return [E_INVAL, 0, 0] };
                let total = (up.1 as usize) * (up.2 as usize);
                if got != n || up.3.len() + n / 4 > total {
                    self.wins[wi].pics.up = None;
                    return [E_INVAL, 0, 0];
                }
                up.3.extend(buf.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) & 0x00FF_FFFF));
                [0, 0, 0]
            }
            op::IMAGE_COMMIT => {
                let Some(up) = self.wins[wi].pics.up.take() else { return [E_INVAL, 0, 0] };
                if up.3.len() != (up.1 as usize) * (up.2 as usize) {
                    return [E_INVAL, 0, 0];
                }
                self.wins[wi].pics.done.retain(|d| d.0 != up.0);
                self.wins[wi].pics.done.push((up.0, up.1, up.2, alloc::rc::Rc::new(up.3)));
                self.share_pictures(wi);
                self.redraw_window(wi);
                [0, 0, 0]
            }
            op::IMAGE_DROP => {
                let gone = arg as u32;
                self.wins[wi].pics.done.retain(|d| d.0 != gone);
                self.redraw_window(wi);
                for c in self.parts_of(wi) {
                    self.wins[c].pics.done.retain(|d| d.0 != gone);
                    self.redraw_window(c);
                }
                [0, 0, 0]
            }
            op::SET_GLASS => {
                let idx = (arg & 0xFF) as usize;
                if idx >= MAX_GLASS {
                    return [E_INVAL, 0, 0];
                }
                // (an app window's pane 0 is the system's glass under all of it: the app cannot change it)
                if idx == 0 && self.wins[wi].kind == Kind::App {
                    return [E_PERM, 0, 0];
                }
                if arg >> 8 & 1 == 0 {
                    self.wins[wi].glass[idx] = None;
                } else {
                    let (x, y, gw, gh) = unpack_rect(w[1]);
                    if gw <= 0 || gh <= 0 || gw > MAX_GLASS_SIDE || gh > MAX_GLASS_SIDE {
                        return [E_INVAL, 0, 0];
                    }
                    self.wins[wi].glass[idx] = Some((Rect::new(x, y, gw, gh), GlassSpec::unpack(arg >> 16, w[2])));
                }
                self.dirty = true;
                [0, 0, 0]
            }
            op::SET_SHADOW => {
                let idx = (arg & 0xFF) as usize;
                if idx >= MAX_GLASS {
                    return [E_INVAL, 0, 0];
                }
                self.wins[wi].shadow[idx] = if arg >> 8 & 1 != 0 { Some(ShadowSpec::unpack(w[1])) } else { None };
                self.dirty = true;
                [0, 0, 0]
            }
            op::LOCK => {
                if !shell {
                    return [E_PERM, 0, 0];
                }
                let Some((client, num)) = self.wins.iter().find(|w| w.kind == Kind::Lock).map(|w| (w.client, w.num)) else { return [E_NOENT, 0, 0] };
                self.push_event(client, Event::Key { window: num, code: KEY_POWER, down: true, mods: 0 });
                [0, 0, 0]
            }
            // (checked by the machine, which has the session service: here there is none)
            op::LOCK_VERIFY | op::LOGIN | op::ADD_USER | op::CREATE_USER | op::REMOVE_CONFIRM => [E_INVAL, 0, 0],
            op::SET_LAYER => {
                // (the shell's and the launcher's overlays, the launcher's own windows (start's strips, which scroll and slide), and an app's own windows over its app
                // window: a part of it that scrolls (the toolkit's `Frame::scrolled`) is a layer whose picture is drawn once and moved)
                if !(matches!(self.wins[wi].kind, Kind::Overlay | Kind::Home) || self.wins[wi].kind == Kind::Popup && self.wins[wi].parent.is_some()) {
                    return [E_INVAL, 0, 0];
                }
                self.wins[wi].layer_round = ((arg >> 8) & 0xFF) as i32;
                self.wins[wi].layer_slide = arg >> 16 & 1 != 0;
                let (x, y) = split_pos(w[1]);
                let (lw, lh) = split_size(w[2]);
                self.wins[wi].layer_rect = if lw > 0 && lh > 0 { Some(rect_of(x, y, lw as i32, lh as i32)) } else { None };
                self.dirty = true;
                [0, 0, 0]
            }
            op::SET_LAYERS => {
                let n = arg as usize;
                if n == 0 || n > op::MAX_LAYER_MOVES {
                    return [E_INVAL, 0, 0];
                }
                let mut all = [0u8; op::MAX_LAYER_MOVES * 16];
                let buf = &mut all[..n * 16];
                let got = self.pages.get(client).map_or(0, |p| ring::scratch_read(p, n * 16, buf));
                if got != buf.len() {
                    return [E_INVAL, 0, 0];
                }
                let word = |i: usize| u32::from_le_bytes(core::array::from_fn(|k| buf[i * 4 + k]));
                for m in 0..n {
                    let num = word(m * 4);
                    let Some(x) = self.wins.iter_mut().find(|x| x.client == client && x.num as u32 == num) else { continue };
                    if !(matches!(x.kind, Kind::Overlay | Kind::Home) || x.kind == Kind::Popup && x.parent.is_some()) {
                        continue;
                    }
                    let (px, py) = (word(m * 4 + 1) as i32, word(m * 4 + 2) as i32);
                    let (lw, lh) = split_size(word(m * 4 + 3) as u64);
                    x.layer_round = 0;
                    x.layer_slide = false;
                    x.layer_rect = if lw > 0 && lh > 0 { Some(rect_of(px, py, lw as i32, lh as i32)) } else { None };
                    self.dirty = true;
                }
                [0, 0, 0]
            }
            op::HOLD => {
                if arg == 0 {
                    if self.held.is_some_and(|h| h.0 == client) {
                        self.held = None;
                    }
                } else if self.top_app().is_some_and(|t| self.wins.iter().any(|w| w.id == t && w.client == client)) {
                    // (not renewed while one is running: an app cannot keep the screen still by asking again and again)
                    if !self.holding() {
                        self.held = Some((client, self.clock + op::MAX_HOLD_MS));
                    }
                } else {
                    return [E_PERM, 0, 0];
                }
                [0, 0, 0]
            }
            op::SET_PAGE => {
                if self.wins[wi].kind != Kind::Home || (arg & 0xFF) as u8 >= metallium_window_proto::PAGE_SLOTS {
                    return [E_INVAL, 0, 0];
                }
                if arg >> 8 & 1 != 0 {
                    let (x, y) = split_pos(w[1]);
                    let (pw, ph) = split_size(w[2]);
                    if pw == 0 || ph == 0 {
                        return [E_INVAL, 0, 0];
                    }
                    let home = rect_of(x, y, pw as i32, ph as i32);
                    self.wins[wi].page = Some(((arg & 0xFF) as u8, home));
                    self.wins[wi].layer_rect = Some(home);
                } else {
                    self.wins[wi].page = None;
                    self.wins[wi].layer_rect = None;
                    self.wins[wi].page_shift = None;
                }
                self.dirty = true;
                [0, 0, 0]
            }
            op::SHIFT_PAGE => {
                let Some((_, home)) = self.wins[wi].page else { return [E_INVAL, 0, 0] };
                let _ = home;
                self.wins[wi].page_shift = if arg & 1 != 0 { Some(w[1] as u32 as i32) } else { None };
                self.dirty = true;
                [0, 0, 0]
            }
            op::TRANSITION => {
                if self.wins[wi].kind != Kind::App || !(op::TRANSITION_FORWARD..=op::TRANSITION_FADE).contains(&arg) {
                    return [E_INVAL, 0, 0];
                }
                self.wins[wi].slide = Some(Slide { kind: arg, waiting: true, ms: 0, last: 0, over_black: false });
                [0, 0, 0]
            }
            op::LEAVE_TILE => {
                // (the launcher's home, or an overlay of the shell's: its action center)
                let over = match self.wins[wi].kind {
                    Kind::Home if self.is_launcher(self.wins[wi].client) => None,
                    Kind::Overlay if shell => Some(self.wins[wi].id),
                    _ => return [E_INVAL, 0, 0],
                };
                let (x, y) = split_pos(w[1]);
                let (tw, th) = split_size(w[2]);
                let (sw, sh) = self.screen;
                let tile = rect_of(x, y, tw as i32, th as i32).intersect(&Rect::new(0, 0, sw, sh));
                self.leave_tile(tile, arg & 0xFFFF, arg & op::LEAVE_GO != 0, over);
                [0, 0, 0]
            }
            op::MAGIC_UNDER => {
                if self.wins[wi].magic_under != (arg & 1 != 0) {
                    self.wins[wi].magic_under = arg & 1 != 0;
                    self.dirty = true;
                }
                [0, 0, 0]
            }
            op::PULL => {
                if self.wins[wi].kind != Kind::App {
                    return [E_PERM, 0, 0];
                }
                let (top, by) = ((arg & 0xFFFF) as i32, (arg >> 16 & 0xFFFF) as i32);
                let to = (top.min(self.screen.1), by.min(self.screen.1 / 4));
                if self.wins[wi].pull != to {
                    self.wins[wi].pull = to;
                    self.dirty = true;
                }
                [0, 0, 0]
            }
            op::SET_FADE => {
                let f = (arg & 0xFF) as u8;
                if self.wins[wi].fade != f {
                    self.wins[wi].fade = f;
                    self.dirty = true;
                }
                [0, 0, 0]
            }
            op::SET_SCALE => {
                self.wins[wi].scale = if arg & 1 != 0 {
                    let (x, y) = split_pos(w[1]);
                    let (sw, sh) = split_size(w[2]);
                    if sw == 0 || sh == 0 {
                        return [E_INVAL, 0, 0];
                    }
                    Some(rect_of(x, y, sw as i32, sh as i32))
                } else {
                    None
                };
                self.dirty = true;
                [0, 0, 0]
            }
            op::FOCUS => {
                let id = self.wins[wi].id;
                self.raise_and_focus(id);
                self.relayout();
                [0, 0, 0]
            }
            op::GESTURE_HOME => {
                if !shell || self.wins[wi].kind != Kind::Gesture {
                    return [E_PERM, 0, 0];
                }
                self.wins[wi].on_home = arg & 1 != 0;
                self.relayout();
                [0, 0, 0]
            }
            op::SURFACE => {
                if self.wins[wi].kind != Kind::App {
                    return [E_PERM, 0, 0];
                }
                let id = self.wins[wi].id;
                if arg & 1 == 0 {
                    self.drop_surface(wi);
                    return [0, 0, 0];
                }
                let (sw, sh) = split_size(w[1]);
                let (sw, sh) = (sw as i32, sh as i32);
                if !(1..=MAX_PICTURE).contains(&sw) || !(1..=MAX_PICTURE).contains(&sh) || (sw * sh) as usize > MAX_SURFACE_PIXELS {
                    return [E_INVAL, 0, 0];
                }
                if self.wins[wi].surface.as_ref().is_none_or(|s| s.size != (sw, sh)) {
                    self.drop_surface(wi);
                    if !self.pages.surface_make(id, client, (sw * sh) as usize) {
                        return [E_NOSPC, 0, 0];
                    }
                    self.wins[wi].surface = Some(Surface { size: (sw, sh), shown: Vec::new(), dest: Rect::new(0, 0, 0, 0), fresh: false, pic: None });
                }
                let slot = self.pages.surface_slot(id);
                if (slot as i64) < 0 {
                    self.drop_surface(wi);
                    return [slot, 0, 0];
                }
                [0, slot, 0]
            }
            op::CAPTURE => {
                if !shell {
                    return [E_PERM, 0, 0];
                }
                let id = self.wins[wi].id;
                if arg & 1 == 0 {
                    if self.grab.is_some_and(|g| g.0 == id) {
                        self.pages.surface_drop(id);
                        self.grab = None;
                    }
                    return [0, 0, 0];
                }
                if self.grab.is_some() || self.wins[wi].surface.is_some() {
                    return [E_EXIST, 0, 0];
                }
                let (cw, ch) = ((self.screen.0 / 4) as u32, (self.screen.1 / 4) as u32);
                if !self.pages.surface_make(id, client, 8 + 2 * (cw * ch) as usize) {
                    return [E_NOSPC, 0, 0];
                }
                let slot = self.pages.surface_slot(id);
                if (slot as i64) < 0 {
                    self.pages.surface_drop(id);
                    return [slot, 0, 0];
                }
                self.grab = Some((id, (cw, ch)));
                [0, slot, size_word(cw, ch)]
            }
            op::SURFACE_SHOW => {
                let id = self.wins[wi].id;
                let Some(size) = self.wins[wi].surface.as_ref().map(|s| s.size) else { return [E_NOENT, 0, 0] };
                let n = (size.0 * size.1) as usize;
                let Some(px) = self.pages.surface(id) else { return [E_NOENT, 0, 0] };
                // (copied now: the app may write the next picture as soon as it has the reply; what it wrote is made opaque here, the GPU's pictures being premultiplied)
                let mut shown = Vec::with_capacity(n);
                shown.extend(px[..n].iter().map(|p| p | 0xFF00_0000));
                let (x, y) = split_pos(w[1]);
                let (dw, dh) = split_size(w[2]);
                let (dw, dh) = if dw == 0 || dh == 0 { size } else { (dw as i32, dh as i32) };
                if let Some(s) = self.wins[wi].surface.as_mut() {
                    s.shown = shown;
                    s.dest = Rect::new(x, y, dw, dh);
                    s.fresh = true;
                }
                // (a video or a viewfinder being shown keeps the screen on, as a screen recording does)
                self.active_at = self.clock.max(1);
                if arg & 1 != 0 {
                    self.wins[wi].frame_wanted = true;
                }
                self.dirty = true;
                [0, 0, 0]
            }
            op::SET_FULLSCREEN => {
                if self.wins[wi].kind != Kind::App {
                    return [E_PERM, 0, 0];
                }
                self.wins[wi].fullscreen = arg & 1 != 0;
                self.relayout();
                [0, 0, 0]
            }
            op::INPUT => {
                let id = self.wins[wi].id;
                if arg & 1 != 0 {
                    self.input = Some(id);
                    self.input_kind = (InputKind::from_u8((arg >> 8) as u8), (arg >> 16) as u16);
                } else if self.input == Some(id) {
                    self.input = None;
                }
                self.relayout();
                [0, 0, 0]
            }
            _ => [E_NOSYS, 0, 0],
        }
    }

    fn create(&mut self, client: u32, (shell, launcher, lock): (bool, bool, bool), num: u8, arg: u64, w1: u64, w2: u64) -> [u64; 3] {
        let Some(kind) = Kind::from_u8(arg as u8) else { return [E_INVAL, 0, 0] };
        let parent = match w2 {
            0 => None,
            p if (p - 1) < MAX_WINDOWS as u64 && self.wins.iter().any(|x| x.client == client && x.num == (p - 1) as u8) => Some((p - 1) as u8),
            _ => return [E_INVAL, 0, 0],
        };
        // (an app's own popup (a menu): only over its own app window, so it shows only while that app is in front and never in recents)
        let app_popup = kind == Kind::Popup && parent.is_some_and(|p| self.wins.iter().any(|x| x.client == client && x.num == p && x.kind == Kind::App));
        if !kind.allowed(shell, launcher, lock) && !app_popup {
            return [E_PERM, 0, 0];
        }
        if self.wins.iter().any(|x| x.client == client && x.num == num) {
            return [E_EXIST, 0, 0];
        }
        if self.wins.len() >= MAX_WINDOWS_TOTAL {
            return [E_NOSPC, 0, 0];
        }
        let (ww, hh) = split_size(w1);
        self.stamp += 1;
        let id = self.next_id;
        self.next_id += 1;
        self.wins.push(Win {
            id,
            client,
            num,
            kind,
            parent,
            want: (ww as i32, hh as i32),
            asked: None,
            rect: Rect::default(),
            title: String::new(),
            frame: None,
            magic: Default::default(),
            upload: None,
            lists: 0,
            pics: Pics::default(),
            glass: [None; MAX_GLASS],
            shadow: [None; MAX_GLASS],
            frame_wanted: false,
            pull: (0, 0),
            magic_under: false,
            scene: scene::ScenePic::default(),
            layer_rect: None,
            layer_round: 0,
            layer_slide: false,
            page: None,
            page_shift: None,
            scale: None,
            text_fade: 0,
            on_home: false,
            fullscreen: false,
            surface: None,
            // (once the animation runs, an app's or the home screen's window starts out of sight and fades in; any other window (the wallpaper, an overlay, the
            // lock screen) is never faded, and must not start faded: nothing would ever bring it back)
            veil: if self.anim_at != 0 && animated(kind) { 255 } else { 0 },
            fade: 0,
            slide: None,
            vstate: 0,
            stamp: self.stamp,
            told: None,
            told_focus: false,
        });
        if kind == Kind::App {
            self.raise_and_focus(id);
        }
        self.relayout();
        [0, id as u64, 0]
    }

    /// Everything the window shows is drawn again (an image it names changed).
    fn redraw_window(&mut self, wi: usize) {
        self.scene_old(wi, None);
        self.dirty = true;
    }

    /// The windows that are parts of window `wi` (a page's parts that scroll, drawn apart: `op::SET_LAYER`).
    fn parts_of(&self, wi: usize) -> Vec<usize> {
        let (client, num) = (self.wins[wi].client, self.wins[wi].num);
        (0..self.wins.len()).filter(|&j| j != wi && self.wins[j].client == client && self.wins[j].parent == Some(num)).collect()
    }

    /// Window `wi`'s pictures are its parts' too: a picture a page draws is the same one wherever the page is cut (the app knows nothing of the parts).
    fn share_pictures(&mut self, wi: usize) {
        let mine: Vec<_> = self.wins[wi].pics.done.iter().map(|d| (d.0, d.1, d.2, d.3.clone())).collect();
        for c in self.parts_of(wi) {
            let mut changed = false;
            for d in &mine {
                let done = &mut self.wins[c].pics.done;
                if !done.iter().any(|h| h.0 == d.0 && alloc::rc::Rc::ptr_eq(&h.3, &d.3)) {
                    done.retain(|h| h.0 != d.0);
                    done.push(d.clone());
                    changed = true;
                }
            }
            if changed && self.wins[c].frame.is_some() {
                self.redraw_window(c);
            }
        }
    }

    fn show(&mut self, wi: usize, bytes: &[u8], frame: bool) -> [u64; 3] {
        let list = match wire::decode(bytes, MAX_COMMANDS, MAX_DATA) {
            Ok(l) => l,
            Err(_) => return [E_INVAL, 0, 0],
        };
        if let Some(p) = self.wins[wi].parent {
            let client = self.wins[wi].client;
            if let Some(main) = self.wins.iter().position(|w| w.client == client && w.num == p) {
                self.share_pictures(main);
            }
        }
        let new = Frame::new(list, &self.wins[wi].pics, &SoftMeasure);
        let win = &mut self.wins[wi];
        win.lists = win.lists.wrapping_add(1);
        // (what of its picture changed, in its own coordinates: only that is drawn again. An image uploaded or dropped has the whole picture drawn again by itself
        // (`redraw_window`), so a list over a large picture need not be)
        let local: Option<Vec<Rect>> = win.frame.as_ref().map(|old| old.diff_images_kept(&new).into_iter().map(|r| Rect::new(r.x, r.y, r.w, r.h)).collect());
        match local {
            Some(v) => {
                self.dirty |= !v.is_empty();
                v.into_iter().for_each(|r| if let Some(o) = win.scene.old.as_mut() { o.push(r) })
            }
            None => {
                self.dirty = true;
                win.scene.old = None
            }
        }
        win.magic = particles::Magic::of(&new.list, &win.pics, Theme::MAGIC_MARK);
        win.frame = Some(new);
        // (the new page has come: it sets off. Drawn again on its way, it goes on from where it is: a page often changes at once, the keyboard gone or a status come in)
        if let Some(s) = win.slide.as_mut().filter(|s| s.waiting) {
            s.waiting = false;
            (s.ms, s.last) = (0, 0);
        }
        win.frame_wanted |= frame;
        [0, 0, 0]
    }

    // ---- layout, focus, events ----

    fn push_event(&mut self, client: u32, e: Event) {
        if let Some(p) = self.pages.get(client) {
            ring::push(p, &e);
        }
    }

    /// The window keys of the on-screen keyboard go to: the one that wants it (`op::INPUT`), while it shows and is its program's in front (an app window or a menu over it),
    /// and no recents are up.
    fn input_window(&self) -> Option<u32> {
        let id = self.input?;
        let w = self.wins.iter().find(|w| w.id == id)?;
        let top = self.top_app().and_then(|t| self.wins.iter().find(|x| x.id == t))?;
        (self.cards.is_empty() && w.client == top.client && matches!(w.kind, Kind::App | Kind::Popup) && self.is_shown(w)).then_some(id)
    }

    /// The app window shown: the one raised last of the program in front (of any program until the manager has said which is).
    fn top_app(&self) -> Option<u32> {
        let front = self.front;
        self.wins.iter().filter(|w| w.kind == Kind::App && front.is_none_or(|f| f == Some(w.client)) && !self.dismissed.contains(&w.client)).max_by_key(|w| w.stamp).map(|w| w.id)
    }

    /// See `op::APP_SHOWN`.
    fn app_shown(&self) -> u64 {
        let top = self.top_app().and_then(|id| self.wins.iter().find(|w| w.id == id));
        top.filter(|w| w.frame.is_some()).map_or(0, |w| (w.id as u64) << 32 | w.lists as u64)
    }

    /// Where recents shows the app window `w`, the card's corners and how far its text has faded: only a program's last raised app window has its card.
    /// The home screen's card in recents (`op::HOME_CARD`): where it is and its corners.
    pub(crate) fn home_card(&self) -> Option<(Rect, u8)> {
        self.cards.iter().find(|c| c.0 == op::HOME_CARD).map(|c| (c.1, c.2))
    }

    fn is_launcher(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client && c.launcher)
    }

    /// Whether `w` is part of the home screen (what recents' home card shows): its pieces, and the launcher's overlays (the drawer, its menus).
    fn of_home(&self, w: &Win) -> bool {
        w.kind == Kind::Home || (w.kind == Kind::Overlay && self.is_launcher(w.client))
    }

    /// Where a home screen window shows while the home card does: its place on the screen fitted into the card as the screen is (`at`, `size`: its picture's place).
    pub(crate) fn in_home_card(&self, w: &Win, at: (i32, i32), size: (i32, i32)) -> Option<Rect> {
        if !self.of_home(w) {
            return None;
        }
        let (h, _) = self.home_card()?;
        let (sw, sh) = (self.screen.0.max(1), self.screen.1.max(1));
        let r = w.scale.unwrap_or(Rect::new(at.0, at.1, size.0, size.1));
        Some(Rect::new(h.x + r.x * h.w / sw, h.y + r.y * h.h / sh, (r.w * h.w / sw).max(1), (r.h * h.h / sh).max(1)))
    }

    /// The card of the app window an app's popup (its menu, a part that scrolls) is over, while it has one in recents: the card, how faded its content is, and the app
    /// window's rectangle.
    fn popup_card_of(&self, w: &Win) -> Option<(Rect, u8, Rect)> {
        let p = w.parent.filter(|_| w.kind == Kind::Popup)?;
        let parent = self.wins.iter().find(|x| x.client == w.client && x.num == p && x.kind == Kind::App)?;
        self.card_of(parent).map(|c| (c.0, c.2, parent.rect))
    }

    fn popup_card(&self, w: &Win) -> Option<Rect> {
        self.popup_card_of(w).map(|c| c.0)
    }

    /// A rectangle of the screen over an app window, fitted into the app's card as the window is (`card`, `pr`: from [`popup_card_of`](Self::popup_card_of)).
    pub(crate) fn fit_in_card(r: Rect, card: Rect, pr: Rect) -> Rect {
        let (pw, ph) = (pr.w.max(1), pr.h.max(1));
        // (each edge mapped, not the corner and the size apart: two rectangles that meet still meet, with no row or column between them)
        let x = |v: i32| card.x + (v - pr.x) * card.w / pw;
        let y = |v: i32| card.y + (v - pr.y) * card.h / ph;
        let (x0, y0) = (x(r.x), y(r.y));
        Rect::new(x0, y0, (x(r.right()) - x0).max(1), (y(r.bottom()) - y0).max(1))
    }

    /// [`fit_in_card`](Self::fit_in_card) for a part that lies over a place its app's page leaves open: the far edges rounded up. Rounded down they end a pixel
    /// short of the opening, and the wallpaper behind showed as a line down the right of the part and along its bottom.
    pub(crate) fn cover_in_card(r: Rect, card: Rect, pr: Rect) -> Rect {
        let (pw, ph) = (pr.w.max(1), pr.h.max(1));
        let d = Self::fit_in_card(r, card, pr);
        let right = card.x + ((r.right() - pr.x) * card.w + pw - 1) / pw;
        let bottom = card.y + ((r.bottom() - pr.y) * card.h + ph - 1) / ph;
        Rect::new(d.x, d.y, (right - d.x).max(1), (bottom - d.y).max(1))
    }

    /// Where an app's popup shows while its app is in a recents card: its place over the app window fitted into the card as the window is (`at`, `size`: its picture's place).
    pub(crate) fn popup_in_card(&self, w: &Win, at: (i32, i32), size: (i32, i32)) -> Option<Rect> {
        let (card, _, pr) = self.popup_card_of(w)?;
        Some(Self::fit_in_card(w.scale.unwrap_or(Rect::new(at.0, at.1, size.0, size.1)), card, pr))
    }

    fn card_of(&self, w: &Win) -> Option<(Rect, u8, u8)> {
        if w.kind != Kind::App {
            return None;
        }
        let &(_, r, radius, fade) = self.cards.iter().find(|c| c.0 == w.client)?;
        let last = self.wins.iter().filter(|x| x.kind == Kind::App && x.client == w.client).max_by_key(|x| x.stamp)?;
        (last.id == w.id).then_some((r, radius, fade))
    }

    /// Each app window's content (text, symbols, images) as faded as its card says, and the home screen's windows' as the home card says (none without a card):
    /// where it changed, the text's places are drawn again.
    fn apply_fades(&mut self) {
        let home_fade = self.cards.iter().find(|c| c.0 == op::HOME_CARD).map_or(0, |c| c.3);
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            // (an app's own windows over it, a part that scrolls, with it)
            let want = if self.of_home(w) { home_fade } else { self.card_of(w).map(|c| c.2).or_else(|| self.popup_card_of(w).map(|c| c.1)).unwrap_or(0) };
            if want == self.wins[i].text_fade {
                continue;
            }
            self.wins[i].text_fade = want;
            // (its content in a picture of its own: the GPU fades it, nothing is drawn again)
            if self.wins[i].scene.content.is_some() {
                self.dirty = true;
                continue;
            }
            let w = &self.wins[i];
            let Some(f) = &w.frame else { continue };
            let d = f.list.damage_per_command(&w.pics, &SoftMeasure);
            // (all of it, shown or not: what shows of a sliding or scrolled picture changes while it fades)
            let rects: Vec<Rect> = f.list.commands().iter().zip(d).filter(|(c, r)| is_content(c) && !r.is_empty()).map(|(_, r)| Rect::new(r.x, r.y, r.w, r.h)).collect();
            if let Some(old) = self.wins[i].scene.old.as_mut() {
                old.extend(rects);
            }
            self.dirty = true;
        }
    }

    fn is_shown(&self, w: &Win) -> bool {
        // (the lock screen's own wallpaper, for the login screen: not while the launcher's is up)
        if w.kind == Kind::Wallpaper && self.is_lockscreen(w.client) && self.has_wallpaper() {
            return false;
        }
        // (locked: the wallpaper and the lock screen only. The lock screen's Magic is open to what is under it, which is never to be the session's apps; and
        // with the lock screen gone, until it is back, the wallpaper alone)
        if self.session_locked {
            return matches!(w.kind, Kind::Wallpaper | Kind::Lock) || self.is_lockscreen(w.client);
        }
        let top = self.top_app();
        let recents = !self.cards.is_empty();
        match w.kind {
            // (recents' cards lie on black: the wallpaper is not shown behind them, unless the home screen has a card of its own)
            Kind::Wallpaper if recents && self.home_card().is_none() => false,
            Kind::App if recents => self.card_of(w).is_some(),
            Kind::App => Some(w.id) == top,
            Kind::Popup => match w.parent {
                // (an app's menu stays over its app in the app's card, where the app fades it out as the card comes)
                Some(_) if recents => self.popup_card(w).is_some(),
                Some(p) => self.wins.iter().find(|x| x.client == w.client && x.num == p).is_none_or(|x| Some(x.id) == top || x.kind != Kind::App),
                None => true,
            },
            // the home screen is under the apps: it is there while no app is, and in its card in recents; the gesture areas only while one is (the handle's strip over
            // the home screen too, if its client says so)
            Kind::Home => (top.is_none() && !recents) || (recents && self.home_card().is_some()),
            Kind::Gesture => top.is_some() || recents || w.on_home,
            // (the launcher's own overlays, its drawer, are part of the home screen: in recents only in its card)
            Kind::Overlay if recents && self.is_launcher(w.client) => self.home_card().is_some(),
            Kind::Keyboard => top.is_some() && !recents,
            _ => true,
        }
    }

    fn raise_and_focus(&mut self, id: u32) {
        self.stamp += 1;
        let s = self.stamp;
        if let Some(w) = self.wins.iter_mut().find(|w| w.id == id) {
            w.stamp = s;
            self.focus = Some(id);
        }
    }

    /// Window `wi`'s surface goes: its memory and its picture.
    fn drop_surface(&mut self, wi: usize) {
        let id = self.wins[wi].id;
        if let Some(s) = self.wins[wi].surface.take() {
            self.pages.surface_drop(id);
            if let Some(p) = s.pic {
                self.scene_frees.push(p);
                self.scene_ids[p as usize] = false;
            }
            self.dirty = true;
        }
    }

    fn remove_window(&mut self, id: u32) {
        if self.input == Some(id) {
            self.input = None;
        }
        if let Some(i) = self.wins.iter().position(|w| w.id == id) {
            self.drop_surface(i);
            let w = self.wins.remove(i);
            for (id, _, _) in [w.scene.pic, w.scene.content].into_iter().flatten() {
                self.scene_frees.push(id);
                self.scene_ids[id as usize] = false;
            }
            self.dirty = true;
            // its children go with it
            let kids: Vec<u32> = self.wins.iter().filter(|x| x.client == w.client && x.parent == Some(w.num)).map(|x| x.id).collect();
            for k in kids {
                self.remove_window(k);
            }
        }
        if self.grab.is_some_and(|g| g.0 == id) {
            self.pages.surface_drop(id);
            self.grab = None;
        }
        self.capture.retain(|c| c.1 != id);
        if self.hover == Some(id) {
            self.hover = None;
        }
        if self.focus == Some(id) {
            self.focus = None;
        }
    }

    /// Place every window, work out who is shown and focused, and tell the clients what changed (a CONFIGURE when the size or state moved, FOCUS when focus did).
    fn relayout(&mut self) {
        if self.focus.is_none_or(|f| !self.wins.iter().any(|w| w.id == f)) {
            self.focus = self.top_app();
        }
        let (sw, sh) = self.screen;
        let screen = Rect::new(0, 0, sw, sh);
        let top = self.top_app();
        let focus = self.focus;
        let mut tell: Vec<(u32, Event)> = Vec::new();
        // (while the keyboard shows, an app's bottom inset is at least its height: what it types into stays in sight)
        let kb = self
            .wins
            .iter()
            .filter(|w| w.kind == Kind::Keyboard && w.asked.is_some_and(|a| !a.intersect(&screen).is_empty()) && self.is_shown(w))
            .map(|w| w.asked.map_or(w.want.1, |a| a.h).min(sh * 2 / 3))
            .max()
            .unwrap_or(0);
        let app_insets = (self.insets.0, self.insets.1.max(kb));
        // (the app in front wants the whole screen, and recents does not show: the shell hides its bars (its gesture windows are told so), and that app is told they take
        // nothing but the keyboard)
        let fullscreen = self.cards.is_empty() && top.is_some_and(|t| self.wins.iter().any(|w| w.id == t && w.fullscreen));
        for i in 0..self.wins.len() {
            let shown = self.is_shown(&self.wins[i]);
            let w = &self.wins[i];
            let rect = match w.kind {
                Kind::Wallpaper => screen,
                // (an app has the whole screen: the bars lie over it, and it is told how much they take)
                Kind::App => screen,
                Kind::Popup => {
                    let (dw, dh) = (if w.want.0 > 0 { w.want.0 } else { sw * 2 / 3 }, if w.want.1 > 0 { w.want.1 } else { sh / 3 });
                    let (dw, dh) = (dw.min(sw), dh.min(sh));
                    w.asked.unwrap_or(Rect::new((sw - dw) / 2, (sh - dh) / 2, dw, dh)).intersect(&screen)
                }
                // (the lock window and the keyboard have no size until their client gives them one: they are then not in the way)
                Kind::Lock | Kind::Keyboard => w.asked.unwrap_or_default().intersect(&screen),
                Kind::Overlay | Kind::Home | Kind::Gesture => {
                    let (dw, dh) = (if w.want.0 > 0 { w.want.0 } else { sw }, if w.want.1 > 0 { w.want.1 } else { sh / 24 });
                    w.asked.unwrap_or(Rect::new(0, 0, dw.min(sw), dh.min(sh))).intersect(&screen)
                }
            };
            let focused = focus == Some(w.id);
            let mut state = shown as u32 | (focused as u32) << 1;
            // (a home screen window in recents' home card is told so: the launcher closes what it had open, its drawer sliding down in the card)
            // (and how far the card has come to its size in recents (`card_progress`), for the launcher's overlays and an app's popups: what they show can follow it)
            let progress = |card: Rect| (((sw - card.w) * 1000 / (sw - recents_card_width(sw)).max(1)).clamp(0, 1000) as u32) << 16;
            if let Some((card, _)) = self.home_card().filter(|_| shown && self.of_home(w)) {
                state |= 4;
                if w.kind == Kind::Overlay {
                    state |= progress(card);
                }
            }
            if let Some(card) = self.popup_card(w).filter(|_| shown) {
                state |= 4 | progress(card);
            }
            // (an app shown as one of recents' cards is told so (no progress: its insets use those bits): a camera, say, stops its live picture)
            if w.kind == Kind::App && shown && !self.cards.is_empty() {
                state |= 4;
            }
            // (the lock window of a locked session: a lock screen that has just started locks at once)
            if w.kind == Kind::Lock && self.session_locked {
                state |= 8;
            }
            if w.kind == Kind::App {
                let (t, b) = if w.fullscreen && fullscreen { (0, kb) } else { app_insets };
                state = with_insets(state, t as u32, b as u32);
            }
            // (a system overlay over an app is told what the bars take, as an app is: they lie over it)
            if self.takes_over(w) {
                state = with_insets(state, self.insets.0 as u32, self.insets.1 as u32);
            }
            if w.kind == Kind::Gesture && fullscreen {
                state |= crate::proto::STATE_FULLSCREEN;
            }
            // (an app window has no glass under it: an app's page is black, drawn by the toolkit, and a pane hidden under it would cost a blur every frame)
            let sys_glass: Option<(Rect, crate::proto::GlassSpec)> = None;
            let cfg = (rect.w, rect.h, state);
            let (id, client, num) = (w.id, w.client, w.num);
            let moved = w.rect != rect;
            let w = &mut self.wins[i];
            if sys_glass.is_some() && w.glass[0] != sys_glass {
                w.glass[0] = sys_glass;
                self.dirty = true;
            }
            let was_shown = w.told.is_some_and(|t| t.2 & 1 != 0);
            if moved || was_shown != shown {
                w.rect = rect;
                self.dirty = true;
            }
            if w.told != Some(cfg) {
                w.told = Some(cfg);
                tell.push((client, Event::Configure { window: num, w: rect.w as u32, h: rect.h as u32, state }));
            }
            if w.told_focus != focused {
                w.told_focus = focused;
                tell.push((client, Event::Focus { window: num, gained: focused }));
            }
            let _ = (id, top);
        }
        // the shell hears whether the keyboard is wanted
        let want = self.input_window().is_some();
        // (told again when another kind of field is typed in, or its cursor was put somewhere)
        let now = want.then_some(self.input_kind);
        if now != self.input_told {
            self.input_told = now;
            let (kind, serial) = now.unwrap_or_default();
            for c in self.clients.iter().filter(|c| c.shell).map(|c| c.id).collect::<Vec<_>>() {
                tell.push((c, Event::Input { on: want, kind, serial }));
            }
        }
        for (c, e) in tell {
            self.push_event(c, e);
        }
    }

    // ---- input ----

    fn visible_order(&self) -> Vec<usize> {
        self.order(false)
    }

    /// The windows to draw, bottom to top: the shown ones, and (`fading`) those an app or the home screen is still fading out.
    fn draw_order(&self) -> Vec<usize> {
        self.order(true)
    }

    fn order(&self, fading: bool) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.wins.len()).filter(|&i| {
            let w = &self.wins[i];
            // (an app's popups go out with it)
            let going = if animated(w.kind) { Some(w) } else { self.app_under(w).filter(|_| self.cards.is_empty()) };
            // (locked: only what is shown, never what is still on its way out)
            self.is_shown(w) || (fading && !self.session_locked && self.anim_at != 0 && going.is_some_and(|g| g.veil < 255))
        }).collect();
        let rank = |k: Kind| match k {
            Kind::Wallpaper => 0,
            Kind::Home => 1,
            Kind::App => 2,
            Kind::Popup => 3,
            Kind::Keyboard => 4,
            Kind::Overlay => 5,
            Kind::Gesture => 6,
            Kind::Lock => 7,
        };
        // (of the app windows the front program's is on top, however long ago it was raised: in recents the card being opened grows over the others, not under
        // the card of the app come from)
        // the card of the app come from. An app's popups (its parts that scroll, its menus) lie with their app, not over every app)
        // (the lock screen's cover: an overlay of the lock screen client's lies over the lock window while that is up)
        let locked = self.locked().is_some();
        v.sort_by_key(|&i| {
            let w = &self.wins[i];
            let (base, over) = self.app_under(w).map_or((w, false), |a| (a, true));
            let front = base.kind == Kind::App && self.front == Some(Some(base.client));
            let cover = locked && w.kind == Kind::Overlay && self.is_lockscreen(w.client);
            (if cover { 8 } else { rank(base.kind) }, front, base.stamp, over, w.stamp)
        });
        v
    }

    /// The passphrase was accepted (`LOCK_VERIFY`): the session is not locked any more, and the lock screen may put its window away.
    pub fn unlock(&mut self) {
        self.session_locked = false;
        self.relayout();
    }

    /// Whether the launcher has its wallpaper up: the desktop of a session that has just started is there (the login screen may go).
    pub fn has_wallpaper(&self) -> bool {
        self.wins.iter().any(|w| w.kind == Kind::Wallpaper && self.is_launcher(w.client))
    }

    /// Whether the session is locked (see `session_locked`).
    pub fn is_locked(&self) -> bool {
        self.session_locked
    }

    /// The lock window, while it has a size: everything else is out of reach.
    fn locked(&self) -> Option<u32> {
        self.wins.iter().find(|w| w.kind == Kind::Lock && !w.rect.is_empty()).map(|w| w.id)
    }

    fn hit(&self, x: i32, y: i32) -> Option<u32> {
        if let Some(l) = self.locked() {
            return Some(l);
        }
        if self.session_locked {
            return None;
        }
        let homed = self.home_card().is_some();
        let w = self.visible_order().into_iter().rev().map(|i| &self.wins[i]).find(|w| w.scale.is_none() && self.card_of(w).is_none() && self.popup_card(w).is_none() && !(homed && self.of_home(w)) && w.rect.contains(x, y))?;
        // (a piece of an app's scrolling part (a popup of the app's window with a layer: its coordinates start at the layer's corner, which moves with every
        // step of the scroll) gives its touches to the app's window, whose coordinates stay put: given in the piece's, a finger dragging the content would be
        // placed by where the piece was when the touch came, not where the app last put it, and the content would jump back and forth; and its lift would be lost
        // with a piece the app closes as it scrolls away)
        if w.kind == Kind::Popup && w.layer_rect.is_some() {
            if let Some(app) = w.parent.and_then(|p| self.wins.iter().find(|x| x.client == w.client && x.num == p && x.kind == Kind::App)) {
                return Some(app.id);
            }
        }
        Some(w.id)
    }

    fn deliver_pointer(&mut self, win: u32, id: u8, phase: Phase, x: i32, y: i32) {
        if let Some(w) = self.wins.iter().find(|w| w.id == win) {
            let (client, num, o) = (w.client, w.num, w.origin());
            self.push_event(client, Event::Pointer { window: num, id, phase, x: x - o.0, y: y - o.1 });
        }
    }

    /// A finger or the mouse (`id` 0) at screen coordinates. A touch down goes to the window under it, raises and focuses it; its moves and its end follow it there.
    pub fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) {
        if self.screen_off || self.dead_fingers.contains(&id) {
            match phase {
                Phase::Down if !self.dead_fingers.contains(&id) => self.dead_fingers.push(id),
                Phase::Up | Phase::Cancel => self.dead_fingers.retain(|&f| f != id),
                _ => {}
            }
            return;
        }
        if phase != Phase::Hover {
            self.active_at = self.clock.max(1);
        }
        match phase {
            Phase::Down => {
                let Some(win) = self.hit(x, y) else { return };
                self.capture.retain(|c| c.0 != id);
                self.capture.push((id, win));
                let kind = self.wins.iter().find(|w| w.id == win).map(|w| w.kind);
                if matches!(kind, Some(Kind::App | Kind::Popup | Kind::Overlay | Kind::Home)) {
                    if kind == Some(Kind::App) {
                        self.raise_and_focus(win);
                    } else {
                        self.focus = Some(win);
                    }
                    self.relayout();
                }
                self.deliver_pointer(win, id, phase, x, y);
            }
            Phase::Move | Phase::Up | Phase::Cancel => {
                let Some(&(_, win)) = self.capture.iter().find(|c| c.0 == id) else {
                    if phase == Phase::Move && id == 0 {
                        self.pointer(0, Phase::Hover, x, y);
                    }
                    return;
                };
                if phase != Phase::Move {
                    self.capture.retain(|c| c.0 != id);
                }
                self.deliver_pointer(win, id, phase, x, y);
            }
            Phase::Hover => {
                if let Some(win) = self.hit(x, y) {
                    self.hover = Some(win);
                    self.deliver_pointer(win, id, Phase::Hover, x, y);
                }
            }
        }
    }

    /// A key goes to the focused window.
    pub fn key(&mut self, code: u32, down: bool, mods: u32) {
        // (the volume keys are the system's: the shell's first window gets them, with the lock screen up or an app in front, and nobody else)
        if code == KEY_VOLUMEDOWN || code == KEY_VOLUMEUP {
            if let Some((client, num)) = self.wins.iter().find(|w| self.is_shell(w.client)).map(|w| (w.client, w.num)) {
                self.push_event(client, Event::Key { window: num, code, down, mods });
            }
            return;
        }
        // (the power key turns the display off, and on again; off, no other key does anything)
        if code == KEY_POWER && down && self.screen_off {
            self.wake();
            return;
        }
        if self.screen_off {
            return;
        }
        if down {
            self.active_at = self.clock.max(1);
        }
        // (the lock screen has every key while it is shown, and the power key when it is not: that is how it is asked to lock)
        let lock = self.locked().or_else(|| if code == KEY_POWER { self.wins.iter().find(|w| w.kind == Kind::Lock).map(|w| w.id) } else { None });
        // (locked: the keys are the lock screen's or nobody's)
        let other = if self.session_locked { None } else { self.focus.or_else(|| self.top_app()) };
        if let Some(w) = lock.or(other).and_then(|f| self.wins.iter().find(|w| w.id == f)) {
            let (client, num) = (w.client, w.num);
            self.push_event(client, Event::Key { window: num, code, down, mods });
        }
        if code == KEY_POWER && down {
            self.sleep_screen(false);
        }
    }

    /// The user asked the focused window to close (the back gesture on the last page): the client decides what that means.
    pub fn close_focused(&mut self) {
        if self.locked().is_some() || self.session_locked {
            return;
        }
        if let Some(w) = self.focus.and_then(|f| self.wins.iter().find(|w| w.id == f)) {
            let (client, num) = (w.client, w.num);
            self.push_event(client, Event::Close { window: num });
        }
    }

    // ---- composing ----

    pub fn needs_frame(&self) -> bool {
        !self.screen_off && !self.holding() && (self.dirty || self.wins.iter().any(|w| w.frame_wanted))
    }

    /// Whether the app in front has the picture held (`op::HOLD`), by the clock `animate` was last given.
    fn holding(&self) -> bool {
        self.held.is_some_and(|h| self.clock < h.1)
    }
}

/// A pixel with transparency, premultiplied, alpha in the top byte, from what the same drawing gave over black and over white: the difference is what shows through.
fn premultiplied(black: u32, white: u32) -> u32 {
    let ch = |v: u32, s: u32| (v >> s) & 0xFF;
    let through = [0, 8, 16].iter().map(|&s| ch(white, s).saturating_sub(ch(black, s))).max().unwrap_or(0);
    let a = 255 - through.min(255);
    let c = |s: u32| ch(black, s).min(a) << s;
    a << 24 | c(16) | c(8) | c(0)
}

#[cfg(test)]
mod tests;
