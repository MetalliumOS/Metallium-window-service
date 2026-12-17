//! The window service's core: the compositor of Metallium-OS without a single system call.
//!
//! [`WindowService`] holds the clients (programs that said HELLO), their windows, the layers, the glass regions and what has changed on the screen. The system around it
//! (the screen task, or a test) does four things:
//!
//! * `connect` / `disconnect` a client when a program appears or ends, and `set_shell` when the program manager says it is a shell client;
//! * hands every request to [`WindowService::request`] and sends back the answer;
//! * feeds input to [`WindowService::pointer`] and [`WindowService::key`];
//! * calls [`WindowService::compose`] with the screen's pixels when [`WindowService::needs_frame`], and presents the rectangle it returns.
//!
//! **Layers**, back to front: wallpaper, the one app on top (the other apps are not shown), popups, overlays. Inside a layer the window raised last is on top.
//! **Glass**: a window's glass regions are applied to everything composed below the window, before the window's own list is drawn over them. Because a glass region's
//! result depends on what is behind it, a change anywhere under one redraws the whole region (see `compose`), and a partial redraw gives the same pixels as a full one.
#![no_std]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{wire, Frame, ImageId, ImageRef, Images};
use metallium_draw_soft::{render_at, SoftMeasure};
use metallium_gfx::{Canvas, Rect};
use metallium_glass::{Glass, Scratch};
use metallium_window_proto::*;

pub use metallium_glass as glass;
mod scene;
pub use scene::{Entry, SceneGpu, SCENE_PICS};
pub use metallium_window_proto as proto;

const MAX_CLIENTS: usize = 32;
const MAX_WINDOWS_TOTAL: usize = 64;
const MAX_COMMANDS: usize = 8192;
const MAX_DATA: usize = 128 * 1024;
const MAX_DAMAGE_RECTS: usize = 8;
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
}

#[derive(Default)]
pub struct HeapPages {
    pages: Vec<(u32, Vec<u32>)>,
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
}

struct Client {
    id: u32,
    shell: bool,
    /// The launcher: the home screen's program.
    launcher: bool,
    /// The lock screen: its window takes all input while it is shown, and it may ask for a passphrase to be checked.
    lockscreen: bool,
    hello: bool,
}

/// The images a window uploaded.
#[derive(Default)]
struct Pics {
    done: Vec<(u32, i32, i32, Vec<u32>)>,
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
    upload: Option<(usize, Vec<u8>)>,
    glass: [Option<(Rect, GlassSpec)>; MAX_GLASS],
    frame_wanted: bool,
    stamp: u64,
    /// What the client was last told, to send a CONFIGURE only when it changes.
    told: Option<(i32, i32, u32)>,
    told_focus: bool,
    /// Its picture is kept whole (see `op::SET_LAYER`).
    layer: bool,
    /// The rectangle of the screen the kept picture covers, when the client named one (then the window's own rectangle is only the part of it that shows, and the window's coordinates start at this one's corner).
    layer_rect: Option<Rect>,
    /// The radius of the bottom corners of what a layer shows (0: square).
    layer_round: i32,
    /// The kept picture is drawn at the window's rectangle, from its top left (see `op::SET_LAYER`, bit 16).
    layer_slide: bool,
    /// A page of the launcher's pager (see `op::SET_PAGE`): its slot and home rectangle; how far right of home it is slid (`None`: it is an ordinary window); and how often what it shows changed.
    page: Option<(u8, Rect)>,
    page_shift: Option<i32>,
    rev: u64,
    /// Where the window's coordinates start while it is drawn the ordinary way at a slid place (no kept pictures to show it with).
    page_at: Option<(i32, i32)>,
    /// Where its coordinates started when its rectangle last changed (the rectangle is cut to the screen, so a window sliding in from the edge keeps its corner while its content moves).
    last_origin: Option<(i32, i32)>,
    /// Its picture on the GPU, for the scene path.
    scene: scene::ScenePic,
}

impl Win {
    /// Windows of the upper layer: composed over a copy of what is under them (overlays, the lock screen, the pages of a pager).
    fn is_high(&self) -> bool {
        matches!(self.kind, Kind::Overlay | Kind::Lock) || self.page.is_some()
    }

    /// Where the window's own coordinates start on the screen: the corner of its kept picture, else the place it was asked to be at (which may be partly off the screen), else its rectangle's corner.
    fn origin(&self) -> (i32, i32) {
        if let Some(o) = self.page_at {
            return o;
        }
        match (self.layer_rect, self.asked) {
            (Some(l), _) => (l.x, l.y),
            (None, Some(a)) => (a.x, a.y),
            _ => (self.rect.x, self.rect.y),
        }
    }
}

/// What changed on the screen and has not been composed yet: a few rectangles, merged when they touch.
#[derive(Default)]
struct Damage {
    rects: Vec<Rect>,
}

impl Damage {
    fn add(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let mut r = r;
        let mut i = 0;
        while i < self.rects.len() {
            let o = self.rects[i];
            if r.overlaps(&o) || (r.x <= o.right() && o.x <= r.right() && r.y <= o.bottom() && o.y <= r.bottom()) {
                r = r.union(&o);
                self.rects.swap_remove(i);
                i = 0;
            } else {
                i += 1;
            }
        }
        self.rects.push(r);
        if self.rects.len() > MAX_DAMAGE_RECTS {
            let all = self.rects.iter().fold(self.rects[0], |a, b| a.union(b));
            self.rects.clear();
            self.rects.push(all);
        }
    }
}

/// Where the time of `compose` went since the last [`WindowService::take_stats`] (nanoseconds from the clock the system gave, and pixels).
#[derive(Clone, Copy, Default, Debug)]
pub struct Stats {
    pub frames: u32,
    /// Glass panes taken from the cache / worked out.
    pub glass_hits: u32,
    pub glass_misses: u32,
    pub glass_ns: u64,
    pub glass_px: u64,
    pub draw_ns: u64,
    pub draw_px: u64,
    /// Drawing time and pixels by window: (window id, ns, pixels), the first six windows that drew.
    pub by_window: [(u32, u64, u64); 6],
}

/// What glass made of a pane last time: the same backdrop (by hash), shape and look gives the same pixels, so they are copied back instead of worked out again.
struct GlassMemo {
    win: u32,
    slot: usize,
    pane: Rect,
    look: Glass,
    hash: u64,
    px: Vec<u32>,
}

impl Win {
    /// Whether this window paints every pixel of `r` (screen coordinates) with an opaque colour before anything else, so nothing under it can show: its first command is a plain fill of the whole
    /// window, it has no glass, and `r` is inside it.
    fn covers_opaquely(&self, r: &Rect) -> bool {
        if self.glass.iter().any(|g| g.is_some()) || self.rect.is_empty() || self.rect.intersect(r) != *r {
            return false;
        }
        match self.frame.as_ref().and_then(|f| f.list.commands().first()) {
            Some(metallium_draw::Cmd::Fill { r: f, .. }) => f.x <= 0 && f.y <= 0 && f.right() >= self.rect.w && f.bottom() >= self.rect.h,
            _ => false,
        }
    }
}

/// Grow every rectangle to take in the panes it touches (`grow`), and join the ones that then overlap, until nothing changes: each pixel is composed once.
fn merge_grow(rects: &mut Vec<Rect>, panes: &[Rect], grow: &dyn Fn(&mut Vec<Rect>, &[Rect])) {
    loop {
        grow(rects, panes);
        let mut merged = false;
        let mut i = 0;
        while i < rects.len() {
            let mut j = i + 1;
            while j < rects.len() {
                if rects[i].overlaps(&rects[j]) {
                    rects[i] = rects[i].union(&rects[j]);
                    rects.swap_remove(j);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
        if !merged {
            break;
        }
    }
}

/// The power key's code (Linux's `KEY_POWER`).
pub const KEY_POWER: u32 = 116;

/// A kept picture for the machine to draw onto the screen: the part of `slot`'s picture whose top left is `(sx, sy)` goes to `dst`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerDraw {
    pub slot: u8,
    pub dst: Rect,
    pub sx: i32,
    pub sy: i32,
    /// The picture has transparency (premultiplied, alpha in the top byte) and is blended over what is under it, instead of replacing it: a page without glass (icons over
    /// the wallpaper), whose picture would otherwise carry the wallpaper of its home place along with it.
    pub blend: bool,
    /// A picture of the whole screen (a slot) under this one: the part of it at `dst` is drawn first and this picture blended over it (premultiplied alpha), in one go. A card that slides
    /// shows the blurred screen where it is now this way, its own content over it.
    pub under: Option<u8>,
}

/// A machine's help with glass: something that can shade a pane faster than [`metallium_glass::apply`] (the GPU), maybe with a simpler look.
pub trait GlassHelper {
    /// Shade the pane `(x, y, w, h)` of `buf` (`stride` words a row; the pixels there are the backdrop) in look `g`, if this helper can; returns whether it did (when `false` the pixels are as they were).
    fn pane(&mut self, buf: &mut [u32], stride: usize, pane: (i32, i32, i32, i32), g: &Glass) -> bool;
    /// Keep the rectangle `(x, y, w, h)` of `buf` (a finished picture) in `slot` for later: the machine can show any part of it again without it being composed. Returns whether it did.
    fn layer_capture(&mut self, _buf: &[u32], _stride: usize, _rect: (i32, i32, i32, i32), _slot: u8) -> bool {
        false
    }
    /// Whether the last `layer_capture` made the machine drop the pictures it kept in the other slots (asked once; clears).
    fn layers_dropped(&mut self) -> bool {
        false
    }
}

/// The most pixels the memos hold (4 bytes each).
const MEMO_PIXELS: usize = 3 << 20;

/// A hash of a rectangle of the picture (two interleaved sums, so the two chains run side by side).
fn hash_rect(buf: &[u32], stride: usize, r: Rect) -> u64 {
    let (mut a, mut b) = (0x9E37_79B9u32, 0x85EB_CA6Bu32);
    for y in r.y..r.y + r.h {
        let o = y as usize * stride + r.x as usize;
        let row = &buf[o..o + r.w as usize];
        let mut pairs = row.chunks_exact(2);
        for p in &mut pairs {
            a = (a ^ p[0]).wrapping_mul(0x9E37_79B1).rotate_left(13);
            b = (b ^ p[1]).wrapping_mul(0x85EB_CA77).rotate_left(11);
        }
        for &p in pairs.remainder() {
            a = (a ^ p).wrapping_mul(0x9E37_79B1).rotate_left(13);
        }
        b = b.wrapping_add(y as u32);
    }
    (a as u64) << 32 | b as u64
}

pub struct WindowService<P: Pages> {
    memos: Vec<GlassMemo>,
    clock: Option<fn() -> u64>,
    stats: Stats,
    screen: (i32, i32),
    pages: P,
    clients: Vec<Client>,
    wins: Vec<Win>,
    next_id: u32,
    stamp: u64,
    focus: Option<u32>,
    /// Which window each finger (or the mouse) went down on: its moves and its end go there.
    capture: Vec<(u8, u32)>,
    hover: Option<u32>,
    damage: Damage,
    /// What changed in the overlays only (the status bar, the shade): the layers under them are as they were.
    damage_hi: Damage,
    /// Everything under the overlays as composed (windows of every kind but overlays), kept so that an overlay that moves or changes is drawn over a copy of it instead of over a redraw of it.
    base: Vec<u32>,
    /// Counts what changes the finished picture of a layer window: its own content, and anything else that is drawn (not the window only growing or shrinking).
    layer_gen: u64,
    /// The layer picture the machine holds: which window, at which generation, over which rectangle.
    layer_cache: Option<(u32, u64, Rect)>,
    /// The same for the layer that slides (its pictures are in their own slots: a shade and a drawer keep theirs side by side).
    slide_cache: Option<(u32, u64, Rect)>,
    /// The scene path's picture ids in use, and pictures to free before the next scene.
    scene_ids: [bool; SCENE_PICS],
    scene_frees: Vec<u8>,
    /// The next compose makes a hidden sliding layer's pictures (asked by the machine while nothing happens: the pull that shows it then does not wait).
    prebuild: bool,
    /// `layer_gen` when that was last tried (not again until something changes).
    prebuilt_gen: u64,
    /// What the machine is to copy from the layer picture onto the screen after this compose (the part of it the window shows).
    layer_draws: Vec<LayerDraw>,
    /// Rectangles of the screen the machine copies from the composed picture over the kept pictures it drew (what lies outside the rounded shapes of a slid page's panes).
    restores: Vec<Rect>,
    /// Where the layer window was shown by the machine the last time (to draw it normally if that stops).
    layer_shown: Option<Rect>,
    /// Failed attempts to keep a layer, in a row.
    layer_fails: u32,
    page_fails: u32,
    /// What each page's kept picture was made from: its window, how often it changed, and how often what is under it did.
    page_cache: [Option<(u32, u64, u64)>; metallium_window_proto::PAGE_SLOTS as usize],
    base_rev: u64,
    /// The wallpaper drawn once, whole: it never changes while things move over it, and drawing it again (a picture scaled up) cost about 5 ns a pixel in every frame.
    wall_px: Option<((u32, u64, i32, i32), Vec<u32>)>,
    pager_dirty: bool,
    scratch: Scratch,
    /// Everything redrawn from nothing (the first frame, a changed screen).
    all_dirty: bool,
}

fn isqrt(n: i64) -> i64 {
    let mut x = 0i64;
    while (x + 1) * (x + 1) <= n {
        x += 1;
    }
    x
}

/// The parts of `area` outside every rounded rectangle `(rect, radius)`, as rectangles (rows that look alike are joined).
fn outside_shapes(area: Rect, shapes: &[(Rect, i32)]) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    // the run of rows with the same spans: (spans, first row)
    let mut run: Option<(Vec<(i32, i32)>, i32)> = None;
    let flush = |out: &mut Vec<Rect>, run: &mut Option<(Vec<(i32, i32)>, i32)>, end: i32| {
        if let Some((spans, y0)) = run.take() {
            for (a, b) in spans {
                out.push(Rect::new(a, y0, b - a, end - y0));
            }
        }
    };
    for y in area.y..area.bottom() {
        let mut covered: Vec<(i32, i32)> = Vec::new();
        for &(r, radius) in shapes {
            if y < r.y || y >= r.bottom() {
                continue;
            }
            let rho = radius.min(r.w / 2).min(r.h / 2).max(0) as i64;
            let (i, j) = ((y - r.y) as i64, (r.bottom() - 1 - y) as i64);
            let near = i.min(j);
            let inset = if near < rho {
                let dy2 = 2 * (rho - near) - 1;
                (rho - isqrt(4 * rho * rho - dy2 * dy2) / 2) as i32
            } else {
                0
            };
            covered.push((r.x + inset, r.right() - inset));
        }
        covered.sort_unstable();
        let mut spans: Vec<(i32, i32)> = Vec::new();
        let mut at = area.x;
        for (a, b) in covered {
            if a > at {
                spans.push((at, a.min(area.right())));
            }
            at = at.max(b);
        }
        if at < area.right() {
            spans.push((at, area.right()));
        }
        spans.retain(|&(a, b)| b > a);
        match &run {
            Some((prev, _)) if *prev == spans => {}
            _ => {
                flush(&mut out, &mut run, y);
                run = Some((spans, y));
            }
        }
    }
    flush(&mut out, &mut run, area.bottom());
    out
}

fn rect_of(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w.max(0), h.max(0))
}

impl<P: Pages> WindowService<P> {
    pub fn new(screen_w: i32, screen_h: i32, pages: P) -> WindowService<P> {
        WindowService {
            memos: Vec::new(),
            clock: None,
            stats: Stats::default(),
            screen: (screen_w.max(1), screen_h.max(1)),
            pages,
            clients: Vec::new(),
            wins: Vec::new(),
            next_id: 1,
            stamp: 0,
            focus: None,
            capture: Vec::new(),
            hover: None,
            damage: Damage::default(),
            damage_hi: Damage::default(),
            base: Vec::new(),
            layer_gen: 0,
            layer_cache: None,
            slide_cache: None,
            scene_ids: [false; SCENE_PICS],
            scene_frees: Vec::new(),
            prebuild: false,
            prebuilt_gen: u64::MAX,
            layer_draws: Vec::new(),
            restores: Vec::new(),
            layer_shown: None,
            layer_fails: 0,
            page_fails: 0,
            page_cache: [None; metallium_window_proto::PAGE_SLOTS as usize],
            base_rev: 0,
            wall_px: None,
            pager_dirty: false,
            scratch: Scratch::new(),
            all_dirty: true,
        }
    }

    /// Time `compose` with this clock (nanoseconds): [`take_stats`](Self::take_stats) then says how long glass and drawing took.
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = Some(clock);
    }

    pub fn take_stats(&mut self) -> Stats {
        core::mem::take(&mut self.stats)
    }

    pub fn screen(&self) -> (i32, i32) {
        self.screen
    }

    /// Every connected client (the system checks that their programs still exist and disconnects those that do not).
    pub fn client_ids(&self) -> Vec<u32> {
        self.clients.iter().map(|c| c.id).collect()
    }

    pub fn is_connected(&self, client: u32) -> bool {
        self.clients.iter().any(|c| c.id == client)
    }

    /// Draw everything again on the next `compose` (the display driver restarted, or the buffer cannot be trusted).
    pub fn damage_all(&mut self) {
        self.all_dirty = true;
        self.layer_cache = None;
        self.slide_cache = None;
    }

    pub fn pages(&mut self) -> &mut P {
        &mut self.pages
    }

    /// The screen changed size (rotation, a folded phone): everything is placed and drawn again.
    pub fn resize(&mut self, w: i32, h: i32) {
        self.screen = (w.max(1), h.max(1));
        self.all_dirty = true;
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
        self.clients.push(Client { id: client, shell, launcher: false, lockscreen: false, hello: false });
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

    /// Whether `client` is the lock screen (the machine checks this before it checks a passphrase for it).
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
                if !matches!(self.wins[wi].kind, Kind::Popup | Kind::Overlay | Kind::Home | Kind::Lock) {
                    return [0, 0, 0]; // (apps and the wallpaper are placed by the service)
                }
                let (x, y) = split_pos(w[1]);
                let (ww, hh) = split_size(w[2]);
                self.wins[wi].asked = Some(rect_of(x, y, ww as i32, hh as i32));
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
                let pics = &mut self.wins[wi].pics;
                pics.done.retain(|d| d.0 != up.0);
                pics.done.push(up);
                // (what the window shows may have changed with its pictures: a kept copy of it is old)
                self.wins[wi].rev += 1;
                self.redraw_window(wi);
                [0, 0, 0]
            }
            op::IMAGE_DROP => {
                self.wins[wi].pics.done.retain(|d| d.0 != arg as u32);
                self.wins[wi].rev += 1;
                self.redraw_window(wi);
                [0, 0, 0]
            }
            op::SET_GLASS => {
                let idx = (arg & 0xFF) as usize;
                if idx >= MAX_GLASS {
                    return [E_INVAL, 0, 0];
                }
                let before = self.glass_screen(wi, idx);
                if arg >> 8 & 1 == 0 {
                    self.wins[wi].glass[idx] = None;
                } else {
                    let (x, y, gw, gh) = unpack_rect(w[1]);
                    if gw <= 0 || gh <= 0 || gw > MAX_GLASS_SIDE || gh > MAX_GLASS_SIDE {
                        return [E_INVAL, 0, 0];
                    }
                    self.wins[wi].glass[idx] = Some((Rect::new(x, y, gw, gh), GlassSpec::unpack(arg >> 16, w[2])));
                }
                let after = self.glass_screen(wi, idx);
                let hi = self.wins[wi].is_high();
                self.layer_gen += 1;
                self.wins[wi].rev += 1;
                let dm = if hi { &mut self.damage_hi } else { &mut self.damage };
                dm.add(before);
                dm.add(after);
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
            op::LOCK_VERIFY => [E_INVAL, 0, 0],
            op::SET_LAYER => {
                if self.wins[wi].kind != Kind::Overlay {
                    return [E_INVAL, 0, 0];
                }
                self.wins[wi].layer = arg & 1 != 0;
                self.wins[wi].layer_round = ((arg >> 8) & 0xFF) as i32;
                self.wins[wi].layer_slide = arg >> 16 & 1 != 0;
                let (x, y) = split_pos(w[1]);
                let (lw, lh) = split_size(w[2]);
                self.wins[wi].layer_rect = if lw > 0 && lh > 0 { Some(rect_of(x, y, lw as i32, lh as i32)) } else { None };
                self.layer_gen += 1;
                self.layer_cache = None;
                self.slide_cache = None;
                let area = self.wins[wi].rect;
                self.damage_hi.add(area);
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
                    self.wins[wi].page_at = None;
                }
                self.layer_gen += 1;
                self.page_cache = [None; metallium_window_proto::PAGE_SLOTS as usize];
                self.all_dirty = true;
                [0, 0, 0]
            }
            op::SHIFT_PAGE => {
                let Some((_, home)) = self.wins[wi].page else { return [E_INVAL, 0, 0] };
                let slid = arg & 1 != 0;
                let was = self.wins[wi].page_shift.is_some();
                self.wins[wi].page_shift = if slid { Some(w[1] as u32 as i32) } else { None };
                self.pager_dirty = true;
                if !slid {
                    self.wins[wi].page_at = None;
                }
                if slid && !was {
                    // (what was composed there with the page is composed again without it)
                    self.damage_hi.add(home);
                }
                if was && !slid {
                    // an ordinary window again: it is composed where it is
                    self.damage_hi.add(home);
                    self.damage_hi.add(self.wins[wi].rect);
                }
                [0, 0, 0]
            }
            op::FOCUS => {
                let id = self.wins[wi].id;
                self.raise_and_focus(id);
                self.relayout();
                [0, 0, 0]
            }
            _ => [E_NOSYS, 0, 0],
        }
    }

    fn create(&mut self, client: u32, (shell, launcher, lock): (bool, bool, bool), num: u8, arg: u64, w1: u64, w2: u64) -> [u64; 3] {
        let Some(kind) = Kind::from_u8(arg as u8) else { return [E_INVAL, 0, 0] };
        if !kind.allowed(shell, launcher, lock) {
            return [E_PERM, 0, 0];
        }
        if self.wins.iter().any(|x| x.client == client && x.num == num) {
            return [E_EXIST, 0, 0];
        }
        if self.wins.len() >= MAX_WINDOWS_TOTAL {
            return [E_NOSPC, 0, 0];
        }
        let parent = match w2 {
            0 => None,
            p if (p - 1) < MAX_WINDOWS as u64 && self.wins.iter().any(|x| x.client == client && x.num == (p - 1) as u8) => Some((p - 1) as u8),
            _ => return [E_INVAL, 0, 0],
        };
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
            upload: None,
            pics: Pics::default(),
            glass: [None; MAX_GLASS],
            frame_wanted: false,
            scene: scene::ScenePic::default(),
            layer: false,
            layer_rect: None,
            layer_round: 0,
            layer_slide: false,
            page: None,
            page_shift: None,
            rev: 0,
            page_at: None,
            last_origin: None,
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
        let area = self.wins[wi].rect;
        self.layer_gen += 1;
        self.wins[wi].rev += 1;
        self.scene_old(wi, None);
        self.base_rev += (self.wins[wi].kind == Kind::Wallpaper) as u64;
        if self.wins[wi].is_high() {
            self.damage_hi.add(area);
        } else {
            self.damage.add(area);
        }
    }

    fn show(&mut self, wi: usize, bytes: &[u8], frame: bool) -> [u64; 3] {
        let list = match wire::decode(bytes, MAX_COMMANDS, MAX_DATA) {
            Ok(l) => l,
            Err(_) => return [E_INVAL, 0, 0],
        };
        let new = Frame::new(list, &self.wins[wi].pics, &SoftMeasure);
        // (the kept layer picture is old when this window is the layer's or lies where the picture is: a status bar's clock drawn above a drawer's card does not make it again)
        let r = self.wins[wi].rect;
        let id = self.wins[wi].id;
        let kept = [self.layer_cache, self.slide_cache];
        if kept.iter().all(|k| k.is_none()) || kept.iter().flatten().any(|&(lid, _, l)| lid == id || r.overlaps(&l) || r.is_empty()) {
            self.layer_gen += 1;
        }
        let win = &mut self.wins[wi];
        win.rev += 1;
        self.base_rev += (win.kind == Kind::Wallpaper) as u64;
        let hi = win.is_high();
        let origin = win.origin();
        let area = win.rect;
        let local: Option<Vec<Rect>> = win.frame.as_ref().map(|old| old.diff(&new).into_iter().map(|r| Rect::new(r.x, r.y, r.w, r.h)).collect());
        let dirty: Vec<Rect> = match &local {
            Some(v) => v.iter().map(|r| Rect::new(r.x + origin.0, r.y + origin.1, r.w, r.h)).collect(),
            None => alloc::vec![area],
        };
        match local {
            Some(v) => v.into_iter().for_each(|r| if let Some(o) = win.scene.old.as_mut() { o.push(r) }),
            None => win.scene.old = None,
        }
        win.frame = Some(new);
        win.frame_wanted |= frame;
        let dm = if hi { &mut self.damage_hi } else { &mut self.damage };
        for r in dirty {
            dm.add(r.intersect(&area));
        }
        [0, 0, 0]
    }

    fn glass_screen(&self, wi: usize, idx: usize) -> Rect {
        let w = &self.wins[wi];
        match w.glass[idx] {
            Some((r, _)) => Rect::new(r.x + w.origin().0, r.y + w.origin().1, r.w, r.h).intersect(&w.rect),
            None => Rect::default(),
        }
    }

    // ---- layout, focus, events ----

    fn push_event(&mut self, client: u32, e: Event) {
        if let Some(p) = self.pages.get(client) {
            ring::push(p, &e);
        }
    }

    fn top_app(&self) -> Option<u32> {
        self.wins.iter().filter(|w| w.kind == Kind::App).max_by_key(|w| w.stamp).map(|w| w.id)
    }

    fn is_shown(&self, w: &Win) -> bool {
        let top = self.top_app();
        match w.kind {
            Kind::App => Some(w.id) == top,
            Kind::Popup => match w.parent {
                Some(p) => self.wins.iter().find(|x| x.client == w.client && x.num == p).is_none_or(|x| Some(x.id) == top || x.kind != Kind::App),
                None => true,
            },
            // the home screen is under the apps: it is there while no app is
            Kind::Home => top.is_none(),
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

    fn remove_window(&mut self, id: u32) {
        if let Some(i) = self.wins.iter().position(|w| w.id == id) {
            let w = self.wins.remove(i);
            if let Some((id, _, _)) = w.scene.pic {
                self.scene_frees.push(id);
                self.scene_ids[id as usize] = false;
            }
            self.layer_gen += 1;
            if w.is_high() {
                self.damage_hi.add(w.rect);
            } else {
                self.damage.add(w.rect);
            }
            // its children go with it
            let kids: Vec<u32> = self.wins.iter().filter(|x| x.client == w.client && x.parent == Some(w.num)).map(|x| x.id).collect();
            for k in kids {
                self.remove_window(k);
            }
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
        for i in 0..self.wins.len() {
            let shown = self.is_shown(&self.wins[i]);
            let w = &self.wins[i];
            let rect = match w.kind {
                Kind::App | Kind::Wallpaper => screen,
                Kind::Popup => {
                    let (dw, dh) = (if w.want.0 > 0 { w.want.0 } else { sw * 2 / 3 }, if w.want.1 > 0 { w.want.1 } else { sh / 3 });
                    let (dw, dh) = (dw.min(sw), dh.min(sh));
                    w.asked.unwrap_or(Rect::new((sw - dw) / 2, (sh - dh) / 2, dw, dh)).intersect(&screen)
                }
                // (the lock window has no size until its client gives it one: it is then not in the way)
                Kind::Lock => w.asked.unwrap_or_default().intersect(&screen),
                Kind::Overlay | Kind::Home => {
                    let (dw, dh) = (if w.want.0 > 0 { w.want.0 } else { sw }, if w.want.1 > 0 { w.want.1 } else { sh / 24 });
                    w.asked.unwrap_or(Rect::new(0, 0, dw.min(sw), dh.min(sh))).intersect(&screen)
                }
            };
            let focused = focus == Some(w.id);
            let state = shown as u32 | (focused as u32) << 1;
            let cfg = (rect.w, rect.h, state);
            let (id, client, num) = (w.id, w.client, w.num);
            let moved = w.rect != rect;
            let w = &mut self.wins[i];
            let was_shown = w.told.is_some_and(|t| t.2 & 1 != 0);
            if moved || was_shown != shown {
                let (old, new) = (w.rect, rect);
                // (a layer window that only grows or shrinks leaves its kept picture as it is)
                let explicit = w.layer && w.layer_rect.is_some();
                let keeps = w.layer && (explicit || (old.x, old.y) == (new.x, new.y));
                self.layer_gen += !keeps as u64;
                let dm = if w.is_high() { &mut self.damage_hi } else { &mut self.damage };
                w.rect = rect;
                let origin = w.origin();
                let same_origin = w.last_origin == Some(origin);
                w.last_origin = Some(origin);
                // a shown window with a picture and no glass whose corner stayed put only grew or shrank: what it shows is drawn from its corner, so only the strip that came or went changes
                // (the client's own redraw, if it changes the picture, damages what changed in it)
                if shown && was_shown && w.frame.is_some() && !old.is_empty() && !new.is_empty() && (old.x, old.y) == (new.x, new.y) && same_origin && (keeps || w.glass.iter().all(|g| g.is_none())) {
                    let (xa, xb, ya, yb) = (old.w.min(new.w), old.w.max(new.w), old.h.min(new.h), old.h.max(new.h));
                    if xb > xa {
                        dm.add(Rect::new(new.x + xa, new.y, xb - xa, yb));
                    }
                    if yb > ya {
                        dm.add(Rect::new(new.x, new.y + ya, xa, yb - ya));
                    }
                } else if explicit && shown && was_shown && !old.is_empty() && !new.is_empty() && (old.x, old.w) == (new.x, new.w) && same_origin && old.overlaps(&new) {
                    // a kept window slid its edges up or down: what changed is the strip each edge swept
                    for (a, b) in [(old.y, new.y), (old.bottom(), new.bottom())] {
                        if a != b {
                            dm.add(Rect::new(new.x, a.min(b), new.w, (a - b).abs()));
                        }
                    }
                } else {
                    dm.add(old);
                    if shown {
                        dm.add(new);
                    }
                    // a window that moved or came back must be drawn again where it is now
                    if shown && w.frame.is_some() {
                        dm.add(new);
                    }
                }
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
        for (c, e) in tell {
            self.push_event(c, e);
        }
    }

    // ---- input ----

    fn visible_order(&self) -> Vec<usize> {
        let mut v: Vec<usize> = (0..self.wins.len()).filter(|&i| self.is_shown(&self.wins[i])).collect();
        let rank = |k: Kind| match k {
            Kind::Wallpaper => 0,
            Kind::Home => 1,
            Kind::App => 2,
            Kind::Popup => 3,
            Kind::Overlay => 4,
            Kind::Lock => 5,
        };
        v.sort_by_key(|&i| (rank(self.wins[i].kind), self.wins[i].stamp));
        v
    }

    /// The lock window, while it has a size: everything else is out of reach.
    fn locked(&self) -> Option<u32> {
        self.wins.iter().find(|w| w.kind == Kind::Lock && !w.rect.is_empty()).map(|w| w.id)
    }

    fn hit(&self, x: i32, y: i32) -> Option<u32> {
        if let Some(l) = self.locked() {
            return Some(l);
        }
        self.visible_order().into_iter().rev().map(|i| &self.wins[i]).find(|w| w.rect.contains(x, y)).map(|w| w.id)
    }

    fn deliver_pointer(&mut self, win: u32, id: u8, phase: Phase, x: i32, y: i32) {
        if let Some(w) = self.wins.iter().find(|w| w.id == win) {
            let (client, num, o) = (w.client, w.num, w.origin());
            self.push_event(client, Event::Pointer { window: num, id, phase, x: x - o.0, y: y - o.1 });
        }
    }

    /// A finger or the mouse (`id` 0) at screen coordinates. A touch down goes to the window under it, raises and focuses it; its moves and its end follow it there.
    pub fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) {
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
        // (the lock screen has every key while it is shown, and the power key when it is not: that is how it is asked to lock)
        let lock = self.locked().or_else(|| if code == KEY_POWER { self.wins.iter().find(|w| w.kind == Kind::Lock).map(|w| w.id) } else { None });
        let Some(f) = lock.or(self.focus).or_else(|| self.top_app()) else { return };
        if let Some(w) = self.wins.iter().find(|w| w.id == f) {
            let (client, num) = (w.client, w.num);
            self.push_event(client, Event::Key { window: num, code, down, mods });
        }
    }

    /// The user asked the focused window to close (the back gesture on the last page): the client decides what that means.
    pub fn close_focused(&mut self) {
        if self.locked().is_some() {
            return;
        }
        if let Some(w) = self.focus.and_then(|f| self.wins.iter().find(|w| w.id == f)) {
            let (client, num) = (w.client, w.num);
            self.push_event(client, Event::Close { window: num });
        }
    }

    // ---- composing ----

    pub fn needs_frame(&self) -> bool {
        self.all_dirty || self.prebuild || self.pager_dirty || !self.damage.rects.is_empty() || !self.damage_hi.rects.is_empty() || self.wins.iter().any(|w| w.frame_wanted)
    }

    /// Draw what changed into `buf` (the screen's pixels, `stride` words a row, `screen()` pixels in size). Returns the rectangle to present, if anything was drawn.
    /// Windows that asked to be told when their frame was shown are told now (the caller presents what this returns right after).
    pub fn compose(&mut self, buf: &mut [u32], stride: usize) -> Option<Rect> {
        self.compose_with(buf, stride, None)
    }

    /// [`compose`](Self::compose) with a machine's help for glass: a pane the `helper` takes is left to it (see [`GlassHelper`]); one it does not take is shaded here as ever.
    pub fn compose_with(&mut self, buf: &mut [u32], stride: usize, mut helper: Option<&mut dyn GlassHelper>) -> Option<Rect> {
        let (sw, sh) = self.screen;
        let screen = Rect::new(0, 0, sw, sh);
        if stride < sw as usize || buf.len() < (sh as usize - 1) * stride + sw as usize {
            return None;
        }
        let mut todo = core::mem::take(&mut self.damage.rects);
        if self.all_dirty {
            todo.clear();
            todo.push(screen);
            self.all_dirty = false;
        }
        let live: Vec<u32> = self.wins.iter().map(|w| w.id).collect();
        self.memos.retain(|m| live.contains(&m.win));
        // the layers: everything under the overlays is composed into `base` (kept between frames), then the overlays are drawn over a copy of it into `buf`
        if self.base.len() != buf.len() {
            self.base = alloc::vec![0u32; buf.len()];
            todo.clear();
            todo.push(screen);
        }
        let todo_hi = core::mem::take(&mut self.damage_hi.rects);
        let order = self.visible_order();
        let (high, low): (Vec<usize>, Vec<usize>) = order.iter().copied().partition(|&i| self.wins[i].is_high());
        // a pane's result depends on what is behind it: a change under one redraws all of it, and what that touches redraws too
        // (the glass reads a margin around its pane, `3 * blur + |refract| + 2` pixels, so that is redrawn with it: the pane's backdrop is then the same in a partial redraw as in a full one)
        let panes_of = |this: &Self, layer: &[usize]| -> Vec<Rect> {
            layer
                .iter()
                .flat_map(|&i| {
                    let w = &this.wins[i];
                    w.glass
                        .iter()
                        .flatten()
                        .map(|(r, g)| {
                            let pane = Rect::new(r.x + w.origin().0, r.y + w.origin().1, r.w, r.h).intersect(&w.rect);
                            let pad = 3 * (g.blur as i32).min(metallium_glass::MAX_BLUR) + (g.refract as i32).abs() + 2;
                            (pane, Rect::new(pane.x - pad, pane.y - pad, pane.w + 2 * pad, pane.h + 2 * pad).intersect(&screen))
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|(p, _)| !p.is_empty())
                .map(|(_, grown)| grown)
                .collect()
        };
        let grow = |rects: &mut Vec<Rect>, panes: &[Rect]| {
            for r in rects.iter_mut() {
                *r = r.intersect(&screen);
                loop {
                    let mut grown = false;
                    for p in panes {
                        if r.overlaps(p) && p.union(r) != *r {
                            *r = r.union(p);
                            grown = true;
                        }
                    }
                    if !grown {
                        break;
                    }
                }
            }
        };
        let (panes_low, panes_high) = (panes_of(self, &low), panes_of(self, &high));
        merge_grow(&mut todo, &panes_low, &grow);
        // a layer window (one whose finished picture the machine keeps): found now, to see whether what is under it changed
        self.layer_draws.clear();
        self.restores.clear();
        let cand = if helper.is_some() && self.layer_fails < 3 { self.layer_candidate(&high, screen) } else { None };
        // (a kept picture is old when what was under it changed, whether the window is shown now or not)
        let pad = |l: Rect| Rect::new(l.x - 256, l.y - 256, l.w + 512, l.h + 512);
        let near: Vec<Rect> = cand.map(|c| c.3).into_iter().chain(self.layer_cache.map(|(_, _, l)| pad(l))).chain(self.slide_cache.map(|(_, _, l)| pad(l))).collect();
        if near.iter().any(|g| todo.iter().any(|r| r.overlaps(g))) {
            self.layer_gen += 1;
        }
        // pass 1: what changed under the overlays, into `base`
        let mut base = core::mem::take(&mut self.base);
        let mut redo: Vec<Rect> = Vec::new();
        for r in todo.into_iter().filter(|r| !r.is_empty()) {
            {
                let mut canvas = Canvas::new(&mut base, sw, sh, stride as i32);
                canvas.set_clip(r);
                canvas.fill(r, 0x000000);
            }
            self.compose_rect(&mut base, stride, r, &low, &mut helper);
            redo.push(r);
        }
        // the pages that slide: each has a kept picture (made now if it is old, from the page over the picture under it), drawn by the machine shifted; no kept pictures (no helper, or it failed):
        // they are composed the ordinary way at the shifted place
        let mut high_draw = high.clone();
        let mut pages_dropped = false;
        {
            let slid: Vec<usize> = high.iter().copied().filter(|&i| self.wins[i].page_shift.is_some()).collect();
            if slid.is_empty() {
                // (a bad spell ends with the swipe: the next one tries the kept pictures again)
                self.page_fails = 0;
            }
            let keep = helper.is_some() && self.page_fails < 3;
            for &pi in &slid {
                let (slot, home) = self.wins[pi].page.unwrap_or((0, Rect::default()));
                let dx = self.wins[pi].page_shift.unwrap_or(0);
                let place = Rect::new(home.x + dx, home.y, home.w, home.h);
                let vis = place.intersect(&screen);
                if !keep {
                    // (the window itself, at the slid place)
                    let w = &mut self.wins[pi];
                    w.page_at = Some((place.x, place.y));
                    w.rect = vis;
                    redo.push(home);
                    continue;
                }
                high_draw.retain(|&i| i != pi);
                self.wins[pi].page_at = None;
                if vis.is_empty() {
                    continue;
                }
                let key = (self.wins[pi].id, self.wins[pi].rev, self.base_rev);
                // (a page without glass is kept with transparency: what it draws over black and over white gives each pixel's alpha)
                let clear = self.wins[pi].glass.iter().all(|g| g.is_none());
                if self.page_cache[slot as usize] != Some(key) && clear {
                    let h = home.intersect(&screen);
                    let ok = !h.is_empty() && h == home && {
                        let saved = self.wins[pi].rect;
                        self.wins[pi].rect = home;
                        let mut over_black: Vec<u32> = Vec::with_capacity((home.w * home.h) as usize);
                        for bg in [0x000000u32, 0xFFFFFF] {
                            {
                                let mut canvas = Canvas::new(buf, sw, sh, stride as i32);
                                canvas.set_clip(home);
                                canvas.fill(home, bg);
                            }
                            self.compose_rect(buf, stride, home, &[pi], &mut helper);
                            for y in home.y..home.bottom() {
                                let o = y as usize * stride + home.x as usize;
                                let row = &mut buf[o..o + home.w as usize];
                                if bg == 0 {
                                    over_black.extend_from_slice(row);
                                } else {
                                    let from = ((y - home.y) * home.w) as usize;
                                    for (k, px) in row.iter_mut().enumerate() {
                                        *px = premultiplied(over_black[from + k], *px);
                                    }
                                }
                            }
                        }
                        self.wins[pi].rect = saved;
                        helper.as_deref_mut().is_some_and(|hl| {
                            let ok = hl.layer_capture(buf, stride, (home.x, home.y, home.w, home.h), slot);
                            if hl.layers_dropped() {
                                pages_dropped = true;
                            }
                            ok
                        })
                    };
                    redo.push(home);
                    if ok {
                        self.page_cache[slot as usize] = Some(key);
                        self.page_fails = 0;
                    } else {
                        self.page_cache[slot as usize] = None;
                        self.page_fails += 1;
                        continue;
                    }
                }
                if self.page_cache[slot as usize] != Some(key) {
                    let g = Rect::new(home.x - 96, home.y - 96, home.w + 192, home.h + 192).intersect(&screen);
                    // (the picture's backdrop is the wallpaper alone: the icons of the pages that slide by it are not part of it, or they would be blurred into the card and slide with it)
                    let walls: Vec<usize> = self.visible_order().into_iter().filter(|&i| self.wins[i].kind == Kind::Wallpaper).collect();
                    self.compose_rect(buf, stride, g, &walls, &mut helper);
                    let saved = self.wins[pi].rect;
                    self.wins[pi].rect = home;
                    self.compose_rect(buf, stride, g, &[pi], &mut helper);
                    self.wins[pi].rect = saved;
                    let ok = helper.as_deref_mut().is_some_and(|h| {
                        let ok = h.layer_capture(buf, stride, (home.x, home.y, home.w, home.h), slot);
                        if h.layers_dropped() {
                            pages_dropped = true;
                        }
                        ok
                    });
                    redo.push(g);
                    if ok {
                        self.page_cache[slot as usize] = Some(key);
                        self.page_fails = 0;
                    } else {
                        self.page_cache[slot as usize] = None;
                        self.page_fails += 1;
                        continue;
                    }
                }
                self.layer_draws.push(LayerDraw { slot, dst: vis, sx: vis.x - place.x, sy: vis.y - place.y, blend: clear, under: None });
                // (the picture is a rectangle with the backdrop of its home place in it: what the panes' shapes leave out is the picture of the screen as it is)
                let shape: Vec<(Rect, i32)> = self.wins[pi].glass.iter().flatten().map(|(gr, spec)| (Rect::new(gr.x + place.x, gr.y + place.y, gr.w, gr.h), spec.radius as i32)).collect();
                if !shape.is_empty() {
                    let spans = outside_shapes(vis, &shape);
                    self.restores.extend(spans);
                }
            }
            self.pager_dirty = false;
        }
        // the layer: kept picture of the window (made now if it is not there or is old), shown by the machine after this compose; the window is not composed here then
        let mut layer_on = false;
        let mut dropped = false;
        if let Some((lw, pos, l, g)) = cand {
            let id = self.wins[lw].id;
            let slide = self.wins[lw].layer_slide;
            let have = if slide { self.slide_cache } else { self.layer_cache } == Some((id, self.layer_gen, l));
            let mut built = have;
            if !have && self.wins[lw].layer_slide {
                // A layer that slides: (1) the whole screen as it is under the window, blurred and tinted with the window's glass, kept in its own slot; (2) the window's content without its
                // glass, kept with transparency. Shown, the part of (1) where the card is now goes under (2): the blur is of what is behind the card wherever it is, and nothing is blurred again.
                // (2) is kept first: a picture of another size makes the machine drop the others, and (1) is always the screen's size.
                let glass = self.wins[lw].glass.iter().flatten().next().map(|(_, s)| *s).unwrap_or_default();
                let g = Glass {
                    radius: 0,
                    blur: glass.blur as i32,
                    tint: glass.tint,
                    tint_alpha: glass.tint_alpha as u32,
                    refract: 0,
                    edge: 0,
                    dispersion: 0,
                    specular: 0,
                    clarity: 0,
                };
                let mut ok_c = false;
                {
                    let saved = (self.wins[lw].rect, self.wins[lw].glass);
                    self.wins[lw].rect = l;
                    self.wins[lw].glass = [None; MAX_GLASS];
                    let mut over_black: Vec<u32> = Vec::with_capacity((l.w * l.h) as usize);
                    for bg in [0x000000u32, 0xFFFFFF] {
                        {
                            let mut canvas = Canvas::new(buf, sw, sh, stride as i32);
                            canvas.set_clip(l);
                            canvas.fill(l, bg);
                        }
                        self.compose_rect(buf, stride, l, &[lw], &mut helper);
                        for y in l.y..l.bottom() {
                            let o = y as usize * stride + l.x as usize;
                            let row = &mut buf[o..o + l.w as usize];
                            if bg == 0 {
                                over_black.extend_from_slice(row);
                            } else {
                                let from = ((y - l.y) * l.w) as usize;
                                for (k, px) in row.iter_mut().enumerate() {
                                    *px = premultiplied(over_black[from + k], *px);
                                }
                            }
                        }
                    }
                    (self.wins[lw].rect, self.wins[lw].glass) = saved;
                    ok_c = helper.as_deref_mut().is_some_and(|h| {
                        let ok = h.layer_capture(buf, stride, (l.x, l.y, l.w, l.h), metallium_window_proto::SLIDE_SLOT);
                        if h.layers_dropped() {
                            dropped = true;
                        }
                        ok
                    });
                }
                // (then the blurred screen: the picture of another size above made the machine drop the others, this one is always the screen's size)
                for y in 0..sh {
                    let o = y as usize * stride;
                    buf[o..o + sw as usize].copy_from_slice(&base[o..o + sw as usize]);
                }
                self.compose_rect(buf, stride, screen, &high[..pos], &mut helper);
                let helped = helper.as_deref_mut().is_some_and(|h| h.pane(buf, stride, (0, 0, sw, sh), &g));
                if !helped {
                    metallium_glass::apply(buf, stride, sw as usize, sh as usize, 0, 0, sw, sh, &g, &mut self.scratch);
                }
                let ok_b = helper.as_deref_mut().is_some_and(|h| {
                    let ok = h.layer_capture(buf, stride, (0, 0, sw, sh), metallium_window_proto::BLUR_SLOT);
                    if h.layers_dropped() {
                        dropped = true;
                    }
                    ok
                });
                let ok = ok_c && ok_b;
                redo.push(screen);
                built = ok;
                if ok {
                    self.slide_cache = Some((id, self.layer_gen, l));
                    self.layer_fails = 0;
                } else {
                    self.slide_cache = None;
                    self.layer_fails += 1;
                }
            } else if !have {
                // the picture of the whole rectangle, composed over the picture under it as an ordinary pane would be
                for y in g.y..g.bottom() {
                    let o = y as usize * stride + g.x as usize;
                    buf[o..o + g.w as usize].copy_from_slice(&base[o..o + g.w as usize]);
                }
                let saved = self.wins[lw].rect;
                let origin = self.wins[lw].origin();
                self.wins[lw].rect = Rect::new(origin.0, origin.1, l.right() - origin.0, l.bottom() - origin.1);
                self.compose_rect(buf, stride, g, &high[..=pos], &mut helper);
                self.wins[lw].rect = saved;
                built = helper.as_deref_mut().is_some_and(|h| {
                    let ok = h.layer_capture(buf, stride, (l.x, l.y, l.w, l.h), metallium_window_proto::OVERLAY_SLOT);
                    if h.layers_dropped() {
                        dropped = true;
                    }
                    ok
                });
                // what was composed there is the picture of the window, not what the screen shows: it is composed again below
                redo.push(g);
                if built {
                    self.layer_cache = Some((id, self.layer_gen, l));
                    self.layer_fails = 0;
                } else {
                    self.layer_cache = None;
                    self.layer_fails += 1;
                }
            }
            if built {
                layer_on = true;
                high_draw.retain(|&i| i != lw);
                let wr = self.wins[lw].rect;
                let v = if slide { wr.intersect(&screen) } else { wr.intersect(&l) };
                if !v.is_empty() {
                    let (sx, sy) = if slide { (v.x - wr.x, v.y - wr.y) } else { (v.x - l.x, v.y - l.y) };
                    let under = if slide { Some(metallium_window_proto::BLUR_SLOT) } else { None };
                    let slot = if slide { metallium_window_proto::SLIDE_SLOT } else { metallium_window_proto::OVERLAY_SLOT };
                    self.layer_draws.push(LayerDraw { slot, dst: v, sx, sy, blend: false, under });
                }
                self.layer_shown = Some(v);
                if slide && !v.is_empty() && self.wins[lw].layer_round > 0 {
                    // (the corners of the rectangle the picture is at are put back as they are under it)
                    let spans = outside_shapes(v, &[(wr, self.wins[lw].layer_round)]);
                    self.restores.extend(spans);
                }
                // (a rounded lower edge while the window ends above the screen's bottom: the corners are put back as they are under it)
                let r = self.wins[lw].layer_round.min(v.h);
                if r > 0 && !slide && v.bottom() < screen.bottom() {
                    let area = Rect::new(v.x, v.bottom() - r, v.w, r);
                    let spans = outside_shapes(area, &[(v, r)]);
                    self.restores.extend(spans);
                }
            }
        }
        if pages_dropped || dropped {
            // (keeping a picture of another size made the machine drop the others: they are made again when needed)
            self.page_cache = [None; metallium_window_proto::PAGE_SLOTS as usize];
            // (and the other layer's: what was dropped is all but the picture just kept)
            if pages_dropped || cand.is_some_and(|c| !self.wins[c.0].layer_slide) {
                self.slide_cache = None;
            }
            if pages_dropped || cand.is_some_and(|c| self.wins[c.0].layer_slide) {
                self.layer_cache = None;
            }
        }
        if !layer_on {
            // not kept (or no longer): the window is drawn as any other, all of it where it was last shown by the machine and where it is
            if let Some(v) = self.layer_shown.take() {
                redo.push(v);
            }
            for lw in high.iter().copied().filter(|&i| self.wins[i].layer) {
                redo.push(self.wins[lw].rect);
            }
        }
        // pass 2: the overlays, over a copy of `base`, wherever the layers under them changed or they did
        redo.extend(todo_hi);
        let panes_high: Vec<Rect> = if layer_on { panes_of(self, &high_draw) } else { panes_high };
        merge_grow(&mut redo, &panes_high, &grow);
        let mut drawn: Option<Rect> = None;
        for r in redo.into_iter().filter(|r| !r.is_empty()) {
            for y in r.y..r.bottom() {
                let o = y as usize * stride + r.x as usize;
                buf[o..o + r.w as usize].copy_from_slice(&base[o..o + r.w as usize]);
            }
            self.compose_rect(buf, stride, r, &high_draw, &mut helper);
            drawn = Some(drawn.map_or(r, |d| d.union(&r)));
        }
        self.base = base;
        self.prebuild = false;
        self.stats.frames += drawn.is_some() as u32;
        // the frames that were asked about are on their way to the screen
        let mut told: Vec<(u32, u8)> = Vec::new();
        for w in self.wins.iter_mut().filter(|w| w.frame_wanted) {
            w.frame_wanted = false;
            told.push((w.client, w.num));
        }
        for (c, n) in told {
            self.push_event(c, Event::FrameDone { window: n });
        }
        drawn
    }

    /// The layer window that can be kept this time, if any: its index, its place in `high`, the rectangle of its whole picture, and that grown by what its glass reads.
    /// None when no overlay is a layer, it has no glass or picture, or a window above it covers some of it (then it is composed as any other).
    fn layer_candidate(&self, high: &[usize], screen: Rect) -> Option<(usize, usize, Rect, Rect)> {
        // (the topmost layer window that nothing above it covers: a shade pulled over a drawer is kept, and the drawer under it is drawn the ordinary way)
        (0..high.len()).rev().filter(|&p| self.wins[high[p]].layer && (!self.wins[high[p]].rect.is_empty() || self.hidden_slide(high[p]))).find_map(|p| self.layer_candidate_at(high, p, screen))
    }

    fn layer_candidate_at(&self, high: &[usize], pos: usize, screen: Rect) -> Option<(usize, usize, Rect, Rect)> {
        let w = &self.wins[high[pos]];
        let (gr, g) = w.glass.iter().flatten().next()?;
        w.frame.as_ref()?;
        let origin = w.origin();
        let l = w.layer_rect.unwrap_or(Rect::new(origin.0, origin.1, gr.x + gr.w, gr.y + gr.h)).intersect(&screen);
        // (a window with no size shows nothing: its picture is kept as it is, and not made)
        if l.is_empty() || (w.rect.is_empty() && !self.hidden_slide(high[pos])) || l.w * l.h > 2_700_000 {
            return None;
        }
        if high[pos + 1..].iter().any(|&i| self.wins[i].rect.overlaps(&l)) {
            return None;
        }
        let pad = 3 * (g.blur as i32).min(metallium_glass::MAX_BLUR) + (g.refract as i32).abs() + 2;
        Some((high[pos], pos, l, Rect::new(l.x - pad, l.y - pad, l.w + 2 * pad, l.h + 2 * pad).intersect(&screen)))
    }

    /// A sliding layer window that is hidden now and whose pictures are being made while nothing happens.
    fn hidden_slide(&self, i: usize) -> bool {
        let w = &self.wins[i];
        self.prebuild && w.layer_slide && w.layer_rect.is_some() && w.rect.is_empty()
    }

    /// Whether a hidden sliding layer's pictures are old (the machine asks while nothing happens, then calls [`prebuild`](Self::prebuild)).
    pub fn wants_prebuild(&self) -> bool {
        if self.layer_fails >= 3 || self.prebuilt_gen == self.layer_gen {
            return false;
        }
        let screen = Rect::new(0, 0, self.screen.0, self.screen.1);
        self.wins.iter().any(|w| {
            w.layer && w.layer_slide && w.rect.is_empty() && w.frame.is_some() && w.glass.iter().any(|g| g.is_some()) && w.layer_rect.is_some_and(|l| self.slide_cache != Some((w.id, self.layer_gen, l.intersect(&screen))))
        })
    }

    /// Make a hidden sliding layer's pictures on the next compose.
    pub fn prebuild(&mut self) {
        self.prebuild = true;
        self.prebuilt_gen = self.layer_gen;
    }

    /// What the machine is to copy from the kept layer picture onto the screen now (after it copied what `compose` drew): rectangles of the screen.
    pub fn layers(&self) -> &[LayerDraw] {
        &self.layer_draws
    }

    /// What the machine copies from the composed picture after it drew the kept pictures.
    pub fn restores(&self) -> &[Rect] {
        &self.restores
    }

    /// How often keeping a picture failed in a row: the overlay layer's, the pages'.
    pub fn keep_failures(&self) -> (u32, u32) {
        (self.layer_fails, self.page_fails)
    }

    /// The machine could not show the layer picture: draw the window the ordinary way from now on.
    pub fn layers_failed(&mut self) {
        self.layer_fails = 3;
        self.page_fails = 3;
        self.layer_cache = None;
        self.slide_cache = None;
        self.page_cache = [None; metallium_window_proto::PAGE_SLOTS as usize];
        self.all_dirty = true;
    }

    /// Draw the windows `order` (indexes, bottom to top) into `buf` over the rectangle `r` of the screen (the caller has cleared or filled `r`), with glass and the memos.
    fn compose_rect(&mut self, buf: &mut [u32], stride: usize, r: Rect, order: &[usize], helper: &mut Option<&mut dyn GlassHelper>) {
        let (sw, sh) = self.screen;
        let screen = Rect::new(0, 0, sw, sh);
        // what an opaque window above covers completely is not worth drawing: the windows below it are skipped (a window is opaque when it paints its whole self first, and has no glass)
        let from = order.iter().rposition(|&i| self.wins[i].covers_opaquely(&r)).unwrap_or(0);
        for &i in &order[from..] {
            let w = &self.wins[i];
            if !w.rect.overlaps(&r) {
                continue;
            }
            if w.kind == Kind::Wallpaper && w.frame.is_some() && w.glass.iter().all(|g| g.is_none()) && w.rect == screen && w.origin() == (0, 0) {
                let t0 = self.clock.map_or(0, |c| c());
                let key = (w.id, w.rev, sw, sh);
                if self.wall_px.as_ref().map(|c| c.0) != Some(key) {
                    let mut px = alloc::vec![0u32; (sw * sh) as usize];
                    if let Some(f) = &w.frame {
                        let mut canvas = Canvas::new(&mut px, sw, sh, sw);
                        canvas.set_clip(screen);
                        render_at(&f.list, &w.pics, &mut canvas, 0, 0);
                    }
                    self.wall_px = Some((key, px));
                }
                let a = r.intersect(&screen);
                if let Some((_, px)) = &self.wall_px {
                    for y in a.y..a.bottom() {
                        let (o, so) = (y as usize * stride + a.x as usize, y as usize * sw as usize + a.x as usize);
                        buf[o..o + a.w as usize].copy_from_slice(&px[so..so + a.w as usize]);
                    }
                }
                if let Some(c) = self.clock {
                    let ns = c().saturating_sub(t0);
                    let px = (a.w.max(0) as u64) * (a.h.max(0) as u64);
                    self.stats.draw_ns += ns;
                    self.stats.draw_px += px;
                    let id = self.wins[i].id;
                    let slots = &mut self.stats.by_window;
                    if let Some(k) = slots.iter().position(|e| e.0 == id || e.0 == 0) {
                        slots[k].0 = id;
                        slots[k].1 += ns;
                        slots[k].2 += px;
                    }
                }
                continue;
            }
            for (slot, (gr, spec)) in w.glass.iter().enumerate().filter_map(|(k, g)| g.as_ref().map(|g| (k, g))) {
                let pane = Rect::new(gr.x + w.origin().0, gr.y + w.origin().1, gr.w, gr.h).intersect(&w.rect);
                if pane.is_empty() || !pane.overlaps(&r) {
                    continue;
                }
                let g = Glass {
                    radius: spec.radius as i32,
                    blur: spec.blur as i32,
                    tint: spec.tint,
                    tint_alpha: spec.tint_alpha as u32,
                    refract: spec.refract as i32,
                    edge: spec.edge as i32,
                    dispersion: spec.dispersion as u32,
                    specular: spec.specular as u32,
                    clarity: spec.clarity as u32,
                };
                let t0 = self.clock.map_or(0, |c| c());
                // what the glass reads: the pane and a margin around it (as `apply` takes it), on the screen
                let pad = 3 * g.blur.clamp(0, metallium_glass::MAX_BLUR) + g.refract.abs() + 2;
                let read = Rect::new(pane.x - pad, pane.y - pad, pane.w + 2 * pad, pane.h + 2 * pad).intersect(&screen);
                let hash = hash_rect(buf, stride, read);
                let pane_px = (pane.w as usize) * (pane.h as usize);
                let known = self.memos.iter().position(|m| m.win == w.id && m.slot == slot);
                let hit = known.is_some_and(|k| {
                    let m = &self.memos[k];
                    m.pane == pane && m.look == g && m.hash == hash && m.px.len() == pane_px
                });
                if hit {
                    let m = &self.memos[known.unwrap_or(0)];
                    for (row, y) in (pane.y..pane.y + pane.h).enumerate() {
                        let o = y as usize * stride + pane.x as usize;
                        buf[o..o + pane.w as usize].copy_from_slice(&m.px[row * pane.w as usize..(row + 1) * pane.w as usize]);
                    }
                    self.stats.glass_hits += 1;
                } else {
                    let helped = helper.as_deref_mut().is_some_and(|h| h.pane(buf, stride, (pane.x, pane.y, pane.w, pane.h), &g));
                    if !helped {
                        metallium_glass::apply(buf, stride, sw as usize, sh as usize, pane.x, pane.y, pane.w, pane.h, &g, &mut self.scratch);
                    }
                    self.stats.glass_misses += 1;
                    // remember it, if the memos have room (the oldest go first)
                    let mut px = known.map(|k| core::mem::take(&mut self.memos[k].px)).unwrap_or_default();
                    if let Some(k) = known {
                        self.memos.remove(k);
                    }
                    while !self.memos.is_empty() && self.memos.iter().map(|m| m.px.len()).sum::<usize>() + pane_px > MEMO_PIXELS {
                        self.memos.remove(0);
                    }
                    if pane_px <= MEMO_PIXELS {
                        px.clear();
                        for y in pane.y..pane.y + pane.h {
                            let o = y as usize * stride + pane.x as usize;
                            px.extend_from_slice(&buf[o..o + pane.w as usize]);
                        }
                        self.memos.push(GlassMemo { win: w.id, slot, pane, look: g, hash, px });
                    }
                }
                if let Some(c) = self.clock {
                    self.stats.glass_ns += c().saturating_sub(t0);
                    self.stats.glass_px += pane_px as u64;
                }
            }
            if let Some(f) = &w.frame {
                let t0 = self.clock.map_or(0, |c| c());
                let mut canvas = Canvas::new(buf, sw, sh, stride as i32);
                canvas.set_clip(r.intersect(&w.rect));
                render_at(&f.list, &w.pics, &mut canvas, w.origin().0, w.origin().1);
                if let Some(c) = self.clock {
                    self.stats.draw_ns += c().saturating_sub(t0);
                    let a = r.intersect(&w.rect);
                    let px = (a.w.max(0) as u64) * (a.h.max(0) as u64);
                    self.stats.draw_px += px;
                    let ns = c().saturating_sub(t0);
                    let slots = &mut self.stats.by_window;
                    if let Some(k) = slots.iter().position(|e| e.0 == w.id || e.0 == 0) {
                        slots[k].0 = w.id;
                        slots[k].1 += ns;
                        slots[k].2 += px;
                    }
                }
            }
        }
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
