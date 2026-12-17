//! The window service on Metallium-OS.
//!
//! [`run`] is the screen task's loop: it serves the display endpoint (a call from a program is a window request, answered at once), reads the input driver, drops the windows
//! of programs that ended, and shows what [`WindowService::compose`] drew through the display driver (flush, asynchronous flush or flip: `metallium-surface`).
//! A program's session page is a shared-memory object this task makes and gives to the program's task when it says HELLO.
//!
//! This crate has the `unsafe`: memory the kernel mapped at an address is turned into slices. Programs write that memory too, so only whole words are read or written, and
//! everything read from it is checked by the service.
#![no_std]
#![allow(unsafe_code)]
extern crate alloc;

use alloc::vec::Vec;
use metallium_driver_rt::proto::gpu::{GPU_FLUSH2, GPU_INFO};
use metallium_driver_rt::proto::input::{ev, INPUT_POLL, INPUT_WAIT};
use metallium_driver_rt::{call, mem_map, svc, va, CAP_GRANT, CAP_REVOKE, CLOCK, IPC_RECV, IPC_REPLY, MEM_MAP, SLEEP, SLEEP_US, SYSINFO};
use metallium_surface::{copy_rect, BufferDesc, Format, Note, Outcome, Presenter, Proto, Rect as SwRect, Transport};
use metallium_window_proto::{op, ring, session, Phase, E_INVAL, E_LOGIN, E_NOSPC, E_PERM};
use metallium_window_service::{GlassHelper, Pages, SceneGpu, WindowService};

const SHM_CREATE: u64 = 37;
const FENCE_CREATE: u64 = 50;
const FENCE_WAIT: u64 = 52;
const GPU_HELLO: u64 = 38;
const INPUT_HELLO: u64 = 76;
const GPU_FENCE: u64 = 39;
const GPU_FLIP: u64 = 40;
const GPU_PROTOCOL: u64 = 1;
const INPUT_PROTOCOL: u64 = 1;
const HELLO_REFUSED: u64 = 2;
const BACK_BUFFER: u64 = 12;
/// The display driver's pane op (`GPU_GLASS`, `proto::gpu` in the kernel's driver runtime; this crate pins an older runtime, so the number is here), and the back buffer's number in the drawing ops.
const GPU_GLASS: u64 = 46;
/// `GPU_LAYER`: keep a finished picture on the GPU (sub-op 0) and draw parts of it later (sub-op 1).
const GPU_LAYER: u64 = 47;
const GPU_BACK_ID: u64 = 4;
/// Panes a driver may refuse in a row before the compositor stops asking (an older driver answers 1 to the op).
const GLASS_REFUSALS: u32 = 3;
/// The display driver's slot for the picture under the pages that slide (`GPU_LAYER`; the compositor's are 0 to 5).
const UNDER_SLOT: u8 = 6;
/// Debugging builds only (METALLIUM_SCREEN_DEBUG set when building): screenshots and recordings of the screen into the log, and a line about every finger. The log can end up in
/// places that last (the phone's pstore), so a build that is shared must not have them: what is on the screen would be in it.
const SCREEN_DEBUG: bool = option_env!("METALLIUM_SCREEN_DEBUG").is_some();
const BACK_SLOT: u64 = 14;
const BUFFER_SHIFT: u64 = 8;
const BACK_HANDLE_OFFSET: usize = 0x40_0000;
const PRESENT_ASYNC: u64 = 1 << 16;
const FACTORY_SLOT: u64 = 9;
const GPU_ROLE: u64 = 12;
const R_SEND: u64 = 1;
const R_MAP_WRITE: u64 = 8 | 16;
const E_AGAIN: i64 = -10;
const PRESENT_PATIENCE_TICKS: u64 = 20;

/// Where the screen task's capabilities are (the desktop contract's arguments).
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub display: u64,
    pub gpu: u64,
    pub input: u64,
    pub framebuffer: u64,
    pub fb_handle: usize,
    pub manager: Option<u32>,
    pub power: Option<u64>,
    pub control: u64,
    pub sessions: u64,
}

/// # Safety
/// `addr` must be the address `MEM_MAP` returned for a writable mapping of at least `words` words that stays mapped for `'a`, with no other Rust reference to it live.
unsafe fn words<'a>(addr: usize, words: usize) -> &'a mut [u32] {
    // SAFETY: the caller's contract.
    unsafe { core::slice::from_raw_parts_mut(addr as *mut u32, words) }
}

struct Obj {
    client: u32,
    slot: u64,
    addr: usize,
    /// The slot the page is in in the client's table, once given.
    given: Option<u64>,
}

/// Session pages in shared memory.
#[derive(Default)]
pub struct OsPages {
    objs: Vec<Obj>,
}

impl Pages for OsPages {
    fn create(&mut self, client: u32) -> bool {
        self.release(client);
        let slot = svc(SHM_CREATE, 1, 0, 0, 0, 0)[0] as i64;
        if slot < 0 {
            return false;
        }
        let addr = svc(MEM_MAP, slot as u64, 0, 1, 0, 0)[0] as i64;
        if addr <= 0 {
            svc(CAP_REVOKE, slot as u64, 1, 0, 0, 0);
            return false;
        }
        // (a fresh object is zeroed by the kernel)
        self.objs.push(Obj { client, slot: slot as u64, addr: addr as usize, given: None });
        true
    }

    fn get(&mut self, client: u32) -> Option<&mut [u32]> {
        let o = self.objs.iter().find(|o| o.client == client)?;
        // SAFETY: `addr` is the writable one-page mapping MEM_MAP made for this object; it stays mapped until `release` takes the entry out (which needs `&mut self`), so the
        // slice, borrowed from `self`, cannot outlive it; no other slice of it is live. The program writes the same memory: only words are read and written.
        Some(unsafe { words(o.addr, session::PAGE_WORDS) })
    }

    fn release(&mut self, client: u32) {
        if let Some(i) = self.objs.iter().position(|o| o.client == client) {
            let o = self.objs.remove(i);
            // flag 1: the object itself goes, with every copy and mapping of it (a program still touching it faults, alone)
            svc(CAP_REVOKE, o.slot, 1, 0, 0, 0);
        }
    }

    fn slot(&mut self, client: u32) -> u64 {
        let Some(o) = self.objs.iter_mut().find(|o| o.client == client) else { return E_NOSPC };
        if o.given.is_none() {
            let r = svc(CAP_GRANT, o.slot, client as u64, R_MAP_WRITE, 0, 0)[0] as i64;
            if r < 0 {
                return r as u64;
            }
            o.given = Some(r as u64);
        }
        o.given.unwrap_or(E_NOSPC)
    }
}

struct GpuLink {
    gpu: u64,
}

impl Transport for GpuLink {
    fn call(&mut self, words: [u64; 3]) -> Option<[u64; 3]> {
        publish();
        let (st, r) = call(self.gpu, words);
        (st == 0).then_some(r)
    }
    fn fence_wait(&mut self, fence: u64, value: u64) -> bool {
        svc(FENCE_WAIT, fence, value, PRESENT_PATIENCE_TICKS, 0, 0)[0] as i64 == 0
    }
    fn fence_close(&mut self, fence: u64) {
        svc(CAP_REVOKE, fence, 1, 0, 0, 0);
    }
}

/// A fence the display driver raises when it has finished with a frame (`None`: presents are synchronous).
fn open_present_fence(gpu: u64) -> Option<u64> {
    let f = svc(FENCE_CREATE, FACTORY_SLOT, 0, 0, 0, 0)[0] as i64;
    if f < 0 {
        return None;
    }
    let f = f as u64;
    let driver = (0..64u64).find(|&t| {
        let r = svc(SYSINFO, 3, t, 0, 0, 0);
        r[0] as i64 == 0 && r[3] != 0 && r[5] == GPU_ROLE
    });
    let slot = driver.map_or(-1, |d| svc(CAP_GRANT, f, d, R_SEND, 0, 0)[0] as i64);
    let taken = slot >= 0 && matches!(call(gpu, [GPU_FENCE, slot as u64, 0]), (0, r) if r[0] == 0);
    if !taken {
        svc(CAP_REVOKE, f, 1, 0, 0, 0);
        return None;
    }
    Some(f)
}

fn driver_speaks(ep: u64, op: u64, ours: u64) -> Result<(), u64> {
    match call(ep, [op, ours, 0]) {
        (0, r) if r[0] == HELLO_REFUSED => Err(r[1]),
        _ => Ok(()),
    }
}

/// The GPU's help with glass: a pane's backdrop is written to the buffer being drawn, the display driver shades the pane there, and the result is read back into the picture being composed.
/// Only panes the GPU's simpler look can stand in for (no colour fringe, no sharp-to-blurred fade) are offered.
/// `GPU_PICTURE` and `GPU_SCENE` (the display driver's window pictures and frames: see `docs/gpu-compositor.md`).
const GPU_PICTURE: u64 = 48;
const GPU_SCENE: u64 = 49;
/// Builds with `METALLIUM_GPU_SCENE=1` compose with the GPU: each window a picture it keeps, each frame a scene.
/// The picture id tried at the start (the last one the scene path uses).
const SCENE_PROBE: u8 = (metallium_window_service::SCENE_PICS - 1) as u8;
const GPU_SCENE_BUILD: bool = option_env!("METALLIUM_GPU_SCENE").is_some();

/// The scene path's link to the display driver: what is sent goes through the buffer being drawn (the scene's result replaces all of it at the end).
struct GpuScene<'a> {
    gpu: u64,
    draw: &'a mut [u32],
    buffer: u64,
    screen: (i32, i32),
    sent_px: u64,
}

impl SceneGpu for GpuScene<'_> {
    fn make(&mut self, id: u8, w: i32, h: i32) -> bool {
        let w0 = GPU_PICTURE | self.buffer << BUFFER_SHIFT | (id as u64) << 24;
        let ok = matches!(call(self.gpu, [w0, w as u64 | (h as u64) << 16, 0]), (0, r) if r[0] == 0);
        if !ok {
            metallium_driver_rt::println!("[window-service] the display driver did not make picture {id} ({w}x{h})");
        }
        ok
    }
    fn free(&mut self, id: u8) {
        let w0 = GPU_PICTURE | self.buffer << BUFFER_SHIFT | 1 << 16 | (id as u64) << 24;
        let _ = call(self.gpu, [w0, 0, 0]);
    }
    fn upload(&mut self, id: u8, at: (i32, i32), w: i32, h: i32, px: &[u32]) -> bool {
        let (sw, sh) = self.screen;
        // (in pieces that fit the buffer: a picture is at most the screen's width)
        let mut y0 = 0;
        while y0 < h {
            let rows = (h - y0).min(sh);
            for r in 0..rows {
                let from = ((y0 + r) * w) as usize;
                let to = (r * sw) as usize;
                self.draw[to..to + w as usize].copy_from_slice(&px[from..from + w as usize]);
            }
            publish();
            let w0 = GPU_PICTURE | self.buffer << BUFFER_SHIFT | 2 << 16 | (id as u64) << 24;
            let w1 = (w as u64) << 32 | (rows as u64) << 48;
            let w2 = at.0 as u64 | ((at.1 + y0) as u64) << 16;
            if !matches!(call(self.gpu, [w0, w1, w2]), (0, r) if r[0] == 0) {
                metallium_driver_rt::println!("[window-service] the display driver did not take a part of picture {id} ({w}x{rows} at {},{})", at.0, at.1 + y0);
                return false;
            }
            self.sent_px += (w * rows) as u64;
            y0 += rows;
        }
        true
    }
    fn scene(&mut self, entries: &[[u32; 8]], rects: &[[u32; 2]]) -> bool {
        let (sw, sh) = self.screen;
        let n = entries.len().min(256);
        // (the driver takes at most 4096 rectangles: a scene with more is not drawn, and the caller goes back to the ordinary way)
        let m = rects.len();
        if m > 4096 {
            metallium_driver_rt::println!("[window-service] a scene with {m} tile rectangles: too many");
            return false;
        }
        // (the entries at the buffer's end, the rectangles right after them)
        let at = (sw * sh) as usize - n * 8 - m * 2;
        for (k, e) in entries[..n].iter().enumerate() {
            self.draw[at + k * 8..at + k * 8 + 8].copy_from_slice(e);
        }
        for (k, r) in rects.iter().enumerate() {
            self.draw[at + n * 8 + k * 2..at + n * 8 + k * 2 + 2].copy_from_slice(r);
        }
        publish();
        let w0 = GPU_SCENE | self.buffer << BUFFER_SHIFT | self.buffer << 16;
        let ok = matches!(call(self.gpu, [w0, (at * 4) as u64, n as u64 | (m as u64) << 16]), (0, r) if r[0] == 0);
        if !ok {
            metallium_driver_rt::println!("[window-service] the display driver did not draw a scene of {n}");
        }
        ok
    }
}

struct GpuGlass<'a> {
    gpu: u64,
    draw: &'a mut [u32],
    buffer: u64,
    refusals: &'a mut u32,
    /// Nanoseconds spent writing the backdrop out, waiting for the driver, and reading the result back (and panes done), since the last report.
    times: &'a mut [u64; 4],
    screen: (i32, i32),
    /// The panes the GPU shaded: they hold its result in the buffer being drawn and must be copied there again from the finished picture (the content above them is not in it).
    touched: Vec<SwRect>,
    /// The driver dropped the pictures kept in the other slots when it kept the last one.
    dropped: bool,
    /// The same, for the machine (the compositor takes `dropped`): the picture under the sliding pages went too.
    lost: bool,
}

/// Pictures kept and pictures drawn from the kept ones since the last report.
static KEPT_MADE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static KEPT_DRAWN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

impl GlassHelper for GpuGlass<'_> {
    fn layers_dropped(&mut self) -> bool {
        core::mem::take(&mut self.dropped)
    }

    fn layer_capture(&mut self, buf: &[u32], stride: usize, (x, y, w, h): (i32, i32, i32, i32), slot: u8) -> bool {
        KEPT_MADE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let (sw, sh) = self.screen;
        if x < 0 || y < 0 || x + w > sw || y + h > sh || w < 1 || h < 1 || w * h > 2_700_000 {
            return false;
        }
        // (the display driver reads the picture from the buffer being drawn)
        copy_rect(buf, self.draw, stride as i32, sw, sh, SwRect::new(x, y, w, h));
        let w0 = GPU_LAYER | self.buffer << BUFFER_SHIFT | (slot as u64) << 24;
        let w1 = x as u64 | (y as u64) << 16 | (w as u64) << 32 | (h as u64) << 48;
        publish();
        match call(self.gpu, [w0, w1, 0]) {
            (0, r) if r[0] == 0 => true,
            (0, r) if r[0] == 3 => {
                self.dropped = true;
                self.lost = true;
                true
            }
            (st, r) => {
                // (said a few times: the window is then drawn the ordinary way)
                static SAID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
                if SAID.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 6 {
                    metallium_driver_rt::println!("[window-service] the display driver did not keep a picture ({w}x{h} at {x},{y}, slot {slot}): status {st}, reply {}", r[0]);
                }
                false
            }
        }
    }

    fn pane(&mut self, buf: &mut [u32], stride: usize, (x, y, w, h): (i32, i32, i32, i32), g: &metallium_window_service::glass::Glass) -> bool {
        let (sw, sh) = self.screen;
        if *self.refusals >= GLASS_REFUSALS || g.dispersion != 0 || g.clarity != 0 || g.blur < 3 || w < 8 || h < 8 || w * h > 2_700_000 || x < 0 || y < 0 || x + w > sw || y + h > sh {
            return false;
        }
        let r = SwRect::new(x, y, w, h);
        let t0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        copy_rect(buf, self.draw, stride as i32, sw, sh, r);
        let t1 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        let blur = g.blur.clamp(3, 255) as u64;
        let w0 = GPU_GLASS | self.buffer << BUFFER_SHIFT | blur << 16 | (g.radius.clamp(0, 255) as u64) << 24;
        let w1 = x as u64 | (y as u64) << 16 | (w as u64) << 32 | (h as u64) << 48;
        let w2 = (g.tint & 0xFF_FFFF) as u64 | (g.tint_alpha.min(255) as u64) << 24 | ((g.refract.clamp(-127, 127) as i8 as u8) as u64) << 32 | (g.edge.clamp(0, 255) as u64) << 40;
        publish();
        let answer = call(self.gpu, [w0, w1, w2]);
        let t2 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        match answer {
            (0, r0) if r0[0] == 0 => {
                *self.refusals = 0;
                copy_rect(self.draw, buf, stride as i32, sw, sh, r);
                let t3 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                self.times[0] += t1.saturating_sub(t0);
                self.times[1] += t2.saturating_sub(t1);
                self.times[2] += t3.saturating_sub(t2);
                self.times[3] += 1;
                self.touched.push(r);
                true
            }
            (st, r0) => {
                *self.refusals += 1;
                static SAID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
                if SAID.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 10 {
                    metallium_driver_rt::println!("[window-service] the display driver did not shade a pane ({w}x{h} at {x},{y}): status {st}, reply {}", r0[0]);
                }
                false
            }
        }
    }
}

/// The compositor on the machine, one step at a time.
pub struct Os {
    pub service: WindowService<OsPages>,
    cfg: Config,
    fb: &'static mut [u32],
    fb2: Option<&'static mut [u32]>,
    /// The picture as composed (cached memory).
    shadow: Vec<u32>,
    w: i32,
    presenter: Presenter<GpuLink>,
    idle_since: u64,
    last_tick: u64,
    waiting: [u64; 3],
    /// Where the mouse is and whether its button is down (the driver reports them separately).
    mouse: (i32, i32, bool),
    /// Time spent presenting (ns) since the last report, and when that was (ms).
    present_ns: u64,
    report_at: u64,
    /// How many panes in a row the display driver would not shade.
    glass_refusals: u32,
    /// Frames are scenes the GPU draws (a `METALLIUM_GPU_SCENE` build whose display driver takes them).
    scene_on: bool,
    scene_px: u64,
    /// The GPU's slot `UNDER_SLOT` holds the composed picture as it is (without the pages that slide), and how many times it was taken since the last report.
    under_ok: bool,
    unders: u32,
    /// Debug: a finger's moves while it is down (when it went down, the last move's time and x, moves, longest gap, largest step, frames at the start, x at the start, gaps over 30 ms).
    finger: (u64, u64, i32, u32, u64, i32, u32, i32, u32),
    frames_total: u32,
    /// Wrong passphrases in a row at the lock screen, and when (ms) the next try is allowed.
    verify_fails: u32,
    verify_after: u64,
    /// Time spent copying the picture to the buffer being drawn (ns) since the last report.
    copy_ns: u64,
    /// Of that: waiting for the display driver to draw kept pictures, and the copies of last frame's changes (the other buffer catching up), ns.
    blit_ns: u64,
    catch_ns: u64,
    copied_px: u64,
    /// What the kept pictures drawn into each display buffer covered, until they are drawn there again.
    blit_prev: [Vec<SwRect>; 2],
    /// Screenshots (a debugging aid): the buffer on the screen, whether the volume keys are down, when to take one after a kept picture went away (ms, 0: none), how many were taken.
    front: usize,
    vol: u8,
    had_layer: bool,
    slide_n: u32,
    /// A recording of a finger the host typed (tracking id 10, `scripts/phone-ctl.py`): the frames put on the screen from its touch down to a moment after it lifts, an eighth of the size, and when the recording ends.
    rec: Vec<(u64, Vec<u16>)>,
    rec_on: bool,
    /// Whether the host's fingers are recorded (toggled by its finger at 40,0).
    rec_enabled: bool,
    rec_end: u64,
    slide_shot: bool,
    shot_at: u64,
    shots: u32,
    gpu_times: [u64; 4],
}

/// `r` without `c`: up to four rectangles.
/// The screen's buffers are write-combining memory (nothing of them in the caches; the display driver does no cache maintenance on them): what this CPU wrote may
/// still be on its way to memory, so it waits for that before the driver or the GPU is asked to read them.
fn publish() {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a barrier only: no operands, no memory or registers changed.
    unsafe {
        core::arch::asm!("dsb sy", options(nostack))
    };
}

fn overlaps(a: &SwRect, b: &SwRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h && a.w > 0 && a.h > 0 && b.w > 0 && b.h > 0
}

fn subtract_rect(r: SwRect, c: &SwRect) -> Vec<SwRect> {
    let (x0, y0, x1, y1) = (r.x.max(c.x), r.y.max(c.y), (r.x + r.w).min(c.x + c.w), (r.y + r.h).min(c.y + c.h));
    if x0 >= x1 || y0 >= y1 {
        return alloc::vec![r];
    }
    let mut out = Vec::new();
    if y0 > r.y {
        out.push(SwRect::new(r.x, r.y, r.w, y0 - r.y));
    }
    if y1 < r.y + r.h {
        out.push(SwRect::new(r.x, y1, r.w, r.y + r.h - y1));
    }
    if x0 > r.x {
        out.push(SwRect::new(r.x, y0, x0 - r.x, y1 - y0));
    }
    if x1 < r.x + r.w {
        out.push(SwRect::new(x1, y0, r.x + r.w - x1, y1 - y0));
    }
    out
}

fn now_ms() -> u64 {
    svc(CLOCK, 0, 0, 0, 0, 0)[0] / 1_000_000
}

fn task_alive(task: u32) -> bool {
    // SYSINFO page 3: state 0 = free, 7 = dead
    let r = svc(SYSINFO, 3, task as u64, 0, 0, 0);
    r[0] as i64 == 0 && !matches!(r[3], 0 | 7)
}

impl Os {
    pub fn new(cfg: Config) -> Os {
        for (name, ep, op, ours) in [("display", cfg.gpu, GPU_HELLO, GPU_PROTOCOL), ("input", cfg.input, INPUT_HELLO, INPUT_PROTOCOL)] {
            if let Err(theirs) = driver_speaks(ep, op, ours) {
                metallium_driver_rt::println!("[window-service] refusing the {name} driver: it speaks protocol version {theirs}, this build speaks {ours}");
                metallium_driver_rt::exit(1);
            }
        }
        let (st, info) = call(cfg.gpu, [GPU_INFO, 0, 0]);
        let (w, h) = if st == 0 && info[0] != 0 { ((info[0] & 0xFFFF_FFFF) as i32, (info[0] >> 32) as i32) } else { (1024, 768) };
        if mem_map(cfg.framebuffer, cfg.fb_handle, true) != 0 {
            metallium_driver_rt::println!("[window-service] cannot map the framebuffer");
            metallium_driver_rt::exit(1);
        }
        // SAFETY: the framebuffer capability maps `w * h` words (the display driver made it W * H * 4 bytes) at `va(fb_handle)`, writable, for the life of this task; this is the
        // only slice of it ever made (one `Os` per screen task, never dropped: `run` does not return).
        let fb: &'static mut [u32] = unsafe { words(va(cfg.fb_handle), (w * h) as usize) };
        let fence = open_present_fence(cfg.gpu).unwrap_or(0);
        let fb2 = if mem_map(BACK_SLOT, cfg.fb_handle + BACK_HANDLE_OFFSET, true) == 0 {
            // SAFETY: as for `fb`: the second buffer is the same size, mapped writable for the life of this task, and only this slice of it is ever made.
            let b: &'static mut [u32] = unsafe { words(va(cfg.fb_handle + BACK_HANDLE_OFFSET), (w * h) as usize) };
            Some(b)
        } else {
            None
        };
        metallium_driver_rt::println!("[window-service] up: {w} x {h}, {} buffers, {} presents", if fb2.is_some() { 2 } else { 1 }, if fence != 0 { "asynchronous" } else { "synchronous" });
        let proto = Proto { flush2: GPU_FLUSH2, flip: GPU_FLIP, async_flag: PRESENT_ASYNC, buffer_shift: BUFFER_SHIFT as u32, back_buffer: BACK_BUFFER };
        let desc = BufferDesc::new(w, h, w, Format::Xrgb8888).expect("the screen's size is a buffer's");
        let presenter = Presenter::new(GpuLink { gpu: cfg.gpu }, proto, desc, fence, fb2.is_some());
        let mut service = WindowService::new(w, h, OsPages::default());
        service.set_clock(|| svc(CLOCK, 0, 0, 0, 0, 0)[0]);
        let mut os = Os { service, cfg, fb, fb2, shadow: alloc::vec![0u32; (w * h) as usize], w, presenter, scene_on: false, scene_px: 0, idle_since: 0, last_tick: 0, waiting: [0; 3], mouse: (0, 0, false), present_ns: 0, report_at: 0, glass_refusals: 0, under_ok: false, unders: 0, finger: (0, 0, 0, 0, 0, 0, 0, 0, 0), frames_total: 0, verify_fails: 0, verify_after: 0, copy_ns: 0, blit_ns: 0, catch_ns: 0, copied_px: 0, blit_prev: [Vec::new(), Vec::new()], front: 0, vol: 0, had_layer: false, rec: Vec::new(), rec_on: false, rec_enabled: false, rec_end: 0, slide_n: 0, slide_shot: false, shot_at: 0, shots: 0, gpu_times: [0; 4] };
        // (the scene path when the build asks for it and the display driver makes a picture: else frames are composed the ordinary way)
        if GPU_SCENE_BUILD && os.fb2.is_some() {
            let w0 = GPU_PICTURE | (SCENE_PROBE as u64) << 24;
            os.scene_on = matches!(call(os.cfg.gpu, [w0, 1 | 1 << 16, 0]), (0, r) if r[0] == 0);
            let _ = call(os.cfg.gpu, [GPU_PICTURE | 1 << 16 | (SCENE_PROBE as u64) << 24, 0, 0]);
            metallium_driver_rt::println!("[window-service] frames: {}", if os.scene_on { "scenes drawn by the GPU from window pictures" } else { "composed the ordinary way (the display driver keeps no pictures)" });
        }
        os
    }

    /// `LOCK_VERIFY`: the lock screen's passphrase goes to the session service as the session's own screen task (this one: it logged the session in), which checks it against the user's key slot.
    /// A wrong one costs the key derivation's time there, and after three in a row the next tries are held off here, longer each time (the lock screen is told how long).
    fn lock_verify(&mut self, sender: u32, n: usize) -> [u64; 3] {
        const OK: u64 = 0;
        const E_MORE: u64 = 4;
        const ACT_VERIFY: u64 = 6;
        if !self.service.is_lockscreen(sender) {
            return [E_PERM, 0, 0];
        }
        if self.cfg.sessions == 0 || n == 0 || n > 128 {
            return [E_INVAL, 0, 0];
        }
        let now = now_ms();
        if now < self.verify_after {
            return [E_LOGIN, self.verify_after - now, 0];
        }
        let mut secret = [0u8; 128];
        let got = self.service.pages().get(sender).map_or(0, |p| ring::scratch_read(p, n, &mut secret[..n]));
        if got != n {
            return [E_INVAL, 0, 0];
        }
        let words = |b: &[u8]| {
            let mut c = [0u8; 16];
            c[..b.len().min(16)].copy_from_slice(&b[..b.len().min(16)]);
            (u64::from_le_bytes(c[..8].try_into().unwrap_or([0; 8])), u64::from_le_bytes(c[8..].try_into().unwrap_or([0; 8])))
        };
        // BEGIN names the action (the user is the session's own), then the secret follows in chunks of 16 bytes
        let mut ok = matches!(call(self.cfg.sessions, [1 | ACT_VERIFY << 8, 0, 0]), (0, r) if r[0] == OK);
        let mut verdict = !OK;
        if ok {
            let mut off = 0;
            while off < n {
                let end = (off + 16).min(n);
                let (a, b) = words(&secret[off..end]);
                match call(self.cfg.sessions, [2 | (n as u64) << 8 | (off as u64) << 24, a, b]) {
                    (0, r) if r[0] == E_MORE && end < n => off = end,
                    (0, r) if end == n => {
                        verdict = r[0];
                        break;
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
        }
        secret.iter_mut().for_each(|b| *b = 0);
        if ok && verdict == OK {
            self.verify_fails = 0;
            self.verify_after = 0;
            return [0, 0, 0];
        }
        self.verify_fails += 1;
        let wait = if self.verify_fails >= 3 { (2_000u64 << (self.verify_fails - 3).min(5)).min(60_000) } else { 0 };
        self.verify_after = now_ms() + wait;
        [if ok { E_LOGIN } else { E_INVAL }, wait, 0]
    }

    fn handle(&mut self, sender: u32, w: [u64; 3]) -> [u64; 3] {
        let (o, _, arg) = metallium_window_proto::split0(w[0]);
        if o >= op::MGR_FIRST {
            // the program manager's calls: only the manager, and only to say which program is the shell
            return if Some(sender) == self.cfg.manager && o == op::MGR_SET_SHELL {
                // (the role: 0 none, 1 the desktop, a shell client, 2 the launcher, 3 the lock screen)
                self.service.connect(w[1] as u32, arg == 1);
                self.service.set_shell(w[1] as u32, arg == 1);
                self.service.set_launcher(w[1] as u32, arg == 2);
                self.service.set_lockscreen(w[1] as u32, arg == 3);
                [0, 0, 0]
            } else {
                [E_PERM, 0, 0]
            };
        }
        if !self.service.is_connected(sender) && !self.service.connect(sender, false) {
            return [E_NOSPC, 0, 0];
        }
        if o == op::LOCK_VERIFY {
            return self.lock_verify(sender, arg as usize);
        }
        self.service.request(sender, w)
    }

    fn input(&mut self, e: u64) {
        let (w, h) = self.service.screen();
        let kind = e & 0xFF;
        let code = ((e >> 8) & 0xFFFF) as u16;
        let value = (e >> 32) as u32 as i32;
        let at = |v: i32| (((v as u32 & 0xFFFF) as i32) * (w - 1) / 32767, (((v as u32) >> 16) as i32) * (h - 1) / 32767);
        match kind {
            ev::KEY => {
                // both volume keys together: a screenshot of both screen buffers into the log (see `screenshot`)
                match code {
                    115 => self.vol = self.vol & !1 | (value != 0) as u8,
                    114 => self.vol = self.vol & !2 | ((value != 0) as u8) << 1,
                    _ => {}
                }
                if self.vol == 3 {
                    self.vol = 0;
                    self.screenshot(true);
                }
                self.service.key(code as u32, value != 0, 0)
            }
            ev::MOVE => {
                let (x, y) = at(value);
                self.mouse.0 = x;
                self.mouse.1 = y;
                self.service.pointer(0, Phase::Move, x, y);
            }
            ev::BUTTON if code == 1 => {
                self.mouse.2 = value != 0;
                self.service.pointer(0, if value != 0 { Phase::Down } else { Phase::Up }, self.mouse.0, self.mouse.1);
            }
            ev::TOUCH => {
                let id = (code & 0xF) as u8;
                if id == 10 {
                    match (code >> 4) & 0xF {
                        0 if at(value) == (0, 0) => {
                            // (the host's finger put down in the top left corner: a screenshot now, of the buffer on the screen, the composed picture and the other buffer)
                            self.screenshot(true);
                            return;
                        }
                        0 if (38..=42).contains(&at(value).0) && at(value).1 == 0 => {
                            self.rec_enabled = !self.rec_enabled;
                            return;
                        }
                        // (the end of those two touches goes nowhere either: the host's finger is the one finger 10, and a `pickup` in the middle must go on holding)
                        1 | 2 | 3 if SCREEN_DEBUG && (at(value) == (0, 0) || ((38..=42).contains(&at(value).0) && at(value).1 == 0)) => {
                            if self.rec_on && (code >> 4) & 0xF >= 2 {
                                self.rec_end = now_ms() + 700;
                            }
                            return;
                        }
                        0 if self.rec_enabled => {
                            self.rec.clear();
                            self.rec_on = true;
                            self.rec_end = 0;
                        }
                        2 | 3 if self.rec_on => self.rec_end = now_ms() + 700,
                        _ => {}
                    }
                }
                let phase = match (code >> 4) & 0xF {
                    0 => Phase::Down,
                    1 => Phase::Move,
                    2 => Phase::Up,
                    _ => Phase::Cancel,
                };
                let (x, y) = at(value);
                {
                    let now = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                    let f = &mut self.finger;
                    match phase {
                        Phase::Down => *f = (now, now, x, 0, 0, 0, self.frames_total, x, 0),
                        Phase::Move if f.0 != 0 => {
                            let gap = now.saturating_sub(f.1);
                            f.4 = f.4.max(gap);
                            f.8 += (gap > 30_000_000) as u32;
                            f.5 = f.5.max((x - f.2).abs());
                            f.1 = now;
                            f.2 = x;
                            f.3 += 1;
                        }
                        _ if f.0 != 0 && SCREEN_DEBUG => {
                            let ms = now.saturating_sub(f.0) / 1_000_000;
                            metallium_driver_rt::println!(
                                "[window-service] finger {}: {} ms, moved {} px sideways in {} moves (longest gap {} ms, {} gaps over 30 ms, largest step {} px), {} frames",
                                id, ms, x - f.7, f.3, f.4 / 1_000_000, f.8, f.5, self.frames_total.wrapping_sub(f.6)
                            );
                            f.0 = 0;
                        }
                        _ => {}
                    }
                }
                self.service.pointer(id.max(1), phase, x, y);
            }
            _ => {}
        }
    }

    /// Serve what is waiting (requests, input, timers) and present what changed. Returns whether anything happened.
    pub fn step(&mut self) -> bool {
        let mut busy = false;
        // (a program changes several windows for one frame with a request each, every one waiting for its answer: once something came, a moment more is given for the rest
        // before the frame is drawn, or each of them waited for a frame of its own: the pages of the home screen moved at a quarter of the screen's rate)
        let (mut last, start) = (0u64, svc(CLOCK, 0, 0, 0, 0, 0)[0]);
        loop {
            let r = svc(IPC_RECV, self.cfg.display, 1, 0, 0, 0);
            let st = r[0] as i64;
            if st == E_AGAIN || st < 0 {
                let now = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                if st == E_AGAIN && last != 0 && now.saturating_sub(last) < 400_000 && now.saturating_sub(start) < 3_000_000 {
                    core::hint::spin_loop();
                    continue;
                }
                break;
            }
            last = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            busy = true;
            let reply = self.handle(r[1] as u32, [r[2], r[3], r[4]]);
            if r[5] != 0 {
                svc(IPC_REPLY, reply[0], reply[1], reply[2], 0, 0);
            }
        }
        let mut held = core::mem::take(&mut self.waiting);
        // (input is taken for at most 2 ms before a frame is drawn: with a finger down the input driver reads the touchscreen again at every ask, so there is always
        // something new, and waiting until there was nothing drew no frame at all until the finger was lifted)
        let in0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        loop {
            if held[0] & 0xFF == 0 && svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(in0) > 2_000_000 {
                busy = true;
                break;
            }
            let (st, rep) = if held[0] & 0xFF != 0 { (0, core::mem::take(&mut held)) } else { call(self.cfg.input, [INPUT_POLL, 0, 0]) };
            let n = if st == 0 { (rep[0] & 0xFF) as usize } else { 0 };
            if n == 0 {
                break;
            }
            busy = true;
            for e in rep[1..1 + n.min(2)].iter() {
                self.input(*e);
            }
        }
        // programs that ended: their windows go (every 20 ms)
        let now = now_ms();
        if now.saturating_sub(self.last_tick) >= 20 {
            self.last_tick = now;
            for c in self.service.client_ids() {
                if !task_alive(c) {
                    self.service.disconnect(c);
                    busy = true;
                }
            }
        }
        if self.service.needs_frame() {
            self.render_frame();
            busy = true;
        } else if !self.scene_on && now_ms().saturating_sub(self.idle_since) > 400 && self.service.wants_prebuild() {
            // (nothing happens: a hidden drawer's pictures are made now, so pulling it does not wait for them)
            self.service.prebuild();
            self.render_frame();
            busy = true;
        }
        if self.rec_on && self.rec_end != 0 && now_ms() >= self.rec_end {
            self.rec_on = false;
            self.rec_end = 0;
            self.dump_recording();
        }
        if self.slide_shot {
            self.slide_shot = false;
            if self.shots < 30 {
                self.screenshot(false);
            }
        }
        if self.shot_at != 0 && now_ms() >= self.shot_at && !self.service.needs_frame() {
            self.shot_at = 0;
            if self.shots < 30 {
                self.screenshot(false);
            }
        }
        // where the time goes, every 5 s in which frames were drawn
        if now.saturating_sub(self.report_at) >= 5000 {
            self.report_at = now;
            let s = self.service.take_stats();
            if s.frames > 0 {
                let ms = |ns: u64| ns / 1_000_000;
                metallium_driver_rt::println!(
                    "[window-service] {} frames: glass {} ms ({} kpx, {} panes worked out, {} reused), drawing {} ms ({} kpx), presenting {} ms",
                    s.frames,
                    ms(s.glass_ns),
                    s.glass_px / 1000,
                    s.glass_misses,
                    s.glass_hits,
                    ms(s.draw_ns),
                    s.draw_px / 1000,
                    ms(self.present_ns)
                );
                let mut line = alloc::string::String::new();
                for e in s.by_window.iter().filter(|e| e.0 != 0) {
                    use core::fmt::Write;
                    let _ = write!(line, " w{}: {} ms {} kpx;", e.0, ms(e.1), e.2 / 1000);
                }
                metallium_driver_rt::println!("[window-service]   drawing by window:{} copying to the screen buffer {} ms (catching up {} ms, kept pictures {} ms, {} kpx copied); GPU panes {}: backdrop out {} ms, driver {} ms, result back {} ms", line, ms(self.copy_ns), ms(self.catch_ns), ms(self.blit_ns), self.copied_px / 1000, self.gpu_times[3], ms(self.gpu_times[0]), ms(self.gpu_times[1]), ms(self.gpu_times[2]));
                metallium_driver_rt::println!("[window-service]   kept pictures: {} made, {} drawn, picture under the sliding pages taken {} times; failures in a row: layer {}, pages {}", KEPT_MADE.swap(0, core::sync::atomic::Ordering::Relaxed), KEPT_DRAWN.swap(0, core::sync::atomic::Ordering::Relaxed), core::mem::take(&mut self.unders), self.service.keep_failures().0, self.service.keep_failures().1);
                self.gpu_times = [0; 4];
            }
            self.present_ns = 0;
            self.copy_ns = 0;
            // (the GPU's glass is tried again: a few refusals in a row are not a reason to do all panes here for good)
            if self.glass_refusals >= GLASS_REFUSALS {
                metallium_driver_rt::println!("[window-service] the display driver refused {} panes in a row: trying it again", self.glass_refusals);
            }
            self.glass_refusals = 0;
            self.blit_ns = 0;
            self.catch_ns = 0;
            self.copied_px = 0;
        }
        busy
    }

    /// A screenshot into the log, an eighth of the size: `[shot] begin <buffer> <width> <height>` then `[shot] <row> <x> <hex>` lines (4 hex digits a pixel, RGB 5-6-5) and `[shot] end`.
    /// `scripts/phone-shot.py` makes a picture of them. `both`: the buffer that is not on the screen too. The log is the only way out of the phone, so this is slow (a few seconds).
    fn screenshot(&mut self, both: bool) {
        if !SCREEN_DEBUG {
            return;
        }
        self.shots += 1;
        let (w, h) = (self.w as usize, self.service.screen().1 as usize);
        // the buffer on the screen, the composed picture (what the buffers should hold), and with `both` the buffer that is not on the screen; an eighth of the size
        // (the log drops lines when a lot is sent at once: each line waits a millisecond)
        let step = 8;
        let mut order: alloc::vec::Vec<(usize, &str)> = alloc::vec![(self.front, "front"), (2, "shadow")];
        if both {
            order.push((1 - self.front, "back"));
        }
        for (which, name) in order {
            let buf: &[u32] = match (which, self.fb2.as_deref()) {
                (2, _) => &self.shadow,
                (1, Some(b)) => b,
                _ => &*self.fb,
            };
            if which != 2 {
                metallium_driver_rt::dma::flush(buf.as_ptr() as usize, w * h * 4);
            }
            metallium_driver_rt::println!("[shot] begin {} {} {} {}", which, w / step, h / step, name);
            let mut line = alloc::string::String::new();
            for row in 0..h / step {
                for x0 in (0..w / step).step_by(60) {
                    line.clear();
                    for x in x0..(x0 + 60).min(w / step) {
                        let p = buf[row * step * w + x * step];
                        let v = ((p >> 8) & 0xF800) | ((p >> 5) & 0x07E0) | ((p >> 3) & 0x001F);
                        use core::fmt::Write;
                        let _ = write!(line, "{v:04x}");
                    }
                    metallium_driver_rt::println!("[shot] {row} {x0} {line}");
                    let t = now_ms();
                    while now_ms() == t {}
                }
            }
            metallium_driver_rt::println!("[shot] end {which}");
        }
    }

    /// The frame just put on the screen, an eighth of its size (RGB 5-6-5), into the recording.
    fn record_frame(&mut self) {
        if !SCREEN_DEBUG {
            return;
        }
        let (w, h) = (self.w as usize, self.service.screen().1 as usize);
        let buf: &[u32] = match self.fb2.as_deref() {
            Some(b) if self.front == 1 => b,
            _ => &*self.fb,
        };
        // (the GPU wrote this memory: what the CPU's caches hold of it is dropped first, or an old picture of the buffer is read)
        metallium_driver_rt::dma::flush(buf.as_ptr() as usize, w * h * 4);
        let mut f = Vec::with_capacity((w / 8) * (h / 8));
        for row in 0..h / 8 {
            for x in 0..w / 8 {
                let p = buf[row * 8 * w + x * 8];
                f.push((((p >> 8) & 0xF800) | ((p >> 5) & 0x07E0) | ((p >> 3) & 0x001F)) as u16);
            }
        }
        self.rec.push((now_ms(), f));
    }

    /// The recording into the log: `[shot] begin 3 <w> <h> rec<n>_<ms since the first frame>` per frame, as `screenshot` writes them. Slow (about a second a frame): the screen waits.
    fn dump_recording(&mut self) {
        if !SCREEN_DEBUG {
            return;
        }
        let (w, h) = (self.w as usize / 8, self.service.screen().1 as usize / 8);
        let t0 = self.rec.first().map_or(0, |f| f.0);
        let rec = core::mem::take(&mut self.rec);
        metallium_driver_rt::println!("[shot] recording of {} frames", rec.len());
        for (n, (t, f)) in rec.iter().enumerate() {
            metallium_driver_rt::println!("[shot] begin 3 {} {} rec{:02}_{}", w, h, n, t - t0);
            let mut line = alloc::string::String::new();
            for row in 0..h {
                for x0 in (0..w).step_by(60) {
                    line.clear();
                    for x in x0..(x0 + 60).min(w) {
                        use core::fmt::Write;
                        let _ = write!(line, "{:04x}", f[row * w + x]);
                    }
                    metallium_driver_rt::println!("[shot] {row} {x0} {line}");
                    let t = now_ms();
                    while now_ms() == t {}
                }
            }
            metallium_driver_rt::println!("[shot] end 3");
        }
    }

    fn render_frame(&mut self) {
        let (w, h) = self.service.screen();
        loop {
            let f = self.presenter.begin_frame();
            if f.everything {
                self.service.damage_all();
            }
            // everything is composed in an ordinary (cached) buffer, which always holds the whole current picture, and only what changed is copied to the buffer being drawn: the
            // scanout memory is slow to read and the glass reads the picture behind it over and over
            let to_draw: &mut [u32] = match self.fb2.as_deref_mut() {
                Some(fb2) if f.draw == 1 => fb2,
                _ => &mut *self.fb,
            };
            let changed: Vec<SwRect> = if self.scene_on {
                let c0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                let buffer = if f.draw == 1 { GPU_BACK_ID } else { 0 };
                let mut g = GpuScene { gpu: self.cfg.gpu, draw: &mut *to_draw, buffer, screen: (w, h), sent_px: 0 };
                let ok = self.service.compose_scene(&mut g);
                self.scene_px += g.sent_px;
                self.copy_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(c0);
                if !ok {
                    metallium_driver_rt::println!("[window-service] a scene failed: frames are composed the ordinary way from now on");
                    self.scene_on = false;
                    self.service.damage_all();
                    continue;
                }
                alloc::vec![SwRect::new(0, 0, w, h)]
            } else {
            // with two buffers flipped between frames the GPU may shade panes in the one being drawn (it is not on the screen); with one it would flash on the screen
            let mut gpu_glass = GpuGlass { gpu: self.cfg.gpu, draw: &mut *to_draw, buffer: if f.draw == 1 { GPU_BACK_ID } else { 0 }, refusals: &mut self.glass_refusals, times: &mut self.gpu_times, screen: (w, h), touched: Vec::new(), dropped: false, lost: false };
            let two = self.presenter.flipping();
            let drawn = self.service.compose_with(&mut self.shadow, self.w as usize, if two { Some(&mut gpu_glass) } else { None });
            let touched = core::mem::take(&mut gpu_glass.touched);
            if gpu_glass.lost {
                self.under_ok = false;
            }
            let buffer = if f.draw == 1 { GPU_BACK_ID } else { 0 };
            // the kept pictures of layer windows go on top of what is copied below: the GPU draws them from its own memory, so they cost the CPU nothing
            let layers: Vec<_> = self.service.layers().to_vec();
            let c0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            // Pictures with transparency (icons that slide) are blended over the composed picture, so that must be in the buffer under them first. The GPU keeps it too (slot 6,
            // the whole screen, taken again only when something under the pictures changed) and draws it there: copied by the CPU it was about 1 Mpx a picture, twice a frame.
            let blended: Vec<SwRect> = layers.iter().filter(|d| d.blend).map(|d| SwRect::new(d.dst.x, d.dst.y, d.dst.w, d.dst.h)).collect();
            let fresh: Vec<SwRect> = drawn.iter().map(|r| SwRect::new(r.x, r.y, r.w, r.h)).chain(touched.iter().copied()).collect();
            let mut whole = false;
            // (a change made while nothing was blended is not in the GPU's picture either)
            if blended.is_empty() && !fresh.is_empty() {
                self.under_ok = false;
            }
            if !blended.is_empty() && two && (!self.under_ok || fresh.iter().any(|r| blended.iter().any(|b| overlaps(r, b)))) {
                copy_rect(&self.shadow, to_draw, self.w, w, h, SwRect::new(0, 0, w, h));
                self.copied_px += (w * h) as u64;
                let w0 = GPU_LAYER | buffer << BUFFER_SHIFT | (UNDER_SLOT as u64) << 24;
                let w1 = (w as u64) << 32 | (h as u64) << 48;
                publish();
                self.under_ok = matches!(call(self.cfg.gpu, [w0, w1, 0]), (0, r) if r[0] == 0 || r[0] == 3);
                self.unders += 1;
                whole = true;
            }
            let under = !blended.is_empty() && self.under_ok;
            // (what the pictures cover is not copied: they are drawn over it, or, blended ones, over the picture under them from the GPU)
            let covered: Vec<SwRect> = layers.iter().filter(|d| under || !d.blend).map(|d| SwRect::new(d.dst.x, d.dst.y, d.dst.w, d.dst.h)).collect();
            let minus = |r: SwRect| -> Vec<SwRect> {
                let mut left = alloc::vec![r];
                for c in &covered {
                    left = left.into_iter().flat_map(|p| subtract_rect(p, c)).collect();
                }
                left
            };
            if !whole {
                for r in &f.catch_up {
                    for p in minus(*r) {
                        copy_rect(&self.shadow, to_draw, self.w, w, h, p);
                        self.copied_px += (p.w * p.h) as u64;
                    }
                }
            }
            self.catch_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(c0);
            if !whole {
                for r in &fresh {
                    copy_rect(&self.shadow, to_draw, self.w, w, h, *r);
                }
            }
            let mut layer_failed = false;
            KEPT_DRAWN.fetch_add(layers.len() as u32, core::sync::atomic::Ordering::Relaxed);
            if !layers.is_empty() {
                self.shot_at = 0;
            }
            self.had_layer = !layers.is_empty();
            // (the eighth frame in a row that has kept pictures drawn: a screenshot of what that frame put on the screen, to see a swipe in the middle)
            self.slide_n = if layers.is_empty() { 0 } else { self.slide_n + 1 };
            // (what the pictures drawn two frames ago covered in this buffer is the composed picture again before they are drawn where they are now)
            let which = f.draw as usize & 1;
            let mut also: Vec<SwRect> = Vec::new();
            let now_at: Vec<SwRect> = layers.iter().map(|d| SwRect::new(d.dst.x, d.dst.y, d.dst.w, d.dst.h)).collect();
            // (a picture that replaces what is under it covers it whole; one blended over it, with transparency, needs the composed picture under it first)
            for r in core::mem::take(&mut self.blit_prev[which]) {
                // (only what the pictures leave: the places they are drawn at now are covered anyway)
                for p in minus(r) {
                    if !whole {
                        copy_rect(&self.shadow, to_draw, self.w, w, h, p);
                    }
                    also.push(p);
                }
            }
            if !under {
                for r in &blended {
                    copy_rect(&self.shadow, to_draw, self.w, w, h, *r);
                }
            }
            also.extend(now_at.iter().copied());
            self.blit_prev[which] = now_at;
            publish();
            let b0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            for d in &layers {
                let w1 = d.dst.x as u64 | (d.dst.y as u64) << 16 | (d.dst.w as u64) << 32 | (d.dst.h as u64) << 48;
                let w2 = (d.sx as u64 & 0xffff) | (d.sy as u64 & 0xffff) << 16;
                if let Some(u) = d.under {
                    // (the blurred screen where the card is now (that picture is the whole screen: its part at the same place), then the card's content blended over it)
                    let w0 = GPU_LAYER | buffer << BUFFER_SHIFT | 1 << 16 | (u as u64) << 24;
                    let wu = (d.dst.x as u64 & 0xffff) | (d.dst.y as u64 & 0xffff) << 16;
                    layer_failed |= !matches!(call(self.cfg.gpu, [w0, w1, wu]), (0, a) if a[0] == 0);
                    let w0 = GPU_LAYER | buffer << BUFFER_SHIFT | 1 << 16 | (d.slot as u64) << 24 | 1 << 32;
                    layer_failed |= !matches!(call(self.cfg.gpu, [w0, w1, w2]), (0, a) if a[0] == 0);
                    continue;
                }
                if d.blend && under {
                    // (the picture under it from the same place of the screen, then this one blended over it: one call, one cleaning of the caches)
                    let w0 = GPU_LAYER | buffer << BUFFER_SHIFT | 2 << 16 | (d.slot as u64) << 24 | (UNDER_SLOT as u64) << 40;
                    if !matches!(call(self.cfg.gpu, [w0, w1, w2]), (0, a) if a[0] == 0) {
                        copy_rect(&self.shadow, to_draw, self.w, w, h, SwRect::new(d.dst.x, d.dst.y, d.dst.w, d.dst.h));
                        self.under_ok = false;
                    } else {
                        continue;
                    }
                }
                let w0 = GPU_LAYER | buffer << BUFFER_SHIFT | 1 << 16 | (d.slot as u64) << 24 | (d.blend as u64) << 32;
                layer_failed |= !matches!(call(self.cfg.gpu, [w0, w1, w2]), (0, a) if a[0] == 0);
            }
            self.blit_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(b0);
            for r in self.service.restores() {
                let r = SwRect::new(r.x, r.y, r.w, r.h);
                copy_rect(&self.shadow, to_draw, self.w, w, h, r);
                also.push(r);
            }
            if layer_failed {
                metallium_driver_rt::println!("[window-service] the display driver could not draw a kept layer: the window is drawn the ordinary way from now on");
                self.service.layers_failed();
            }
            self.copy_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(c0);
            // (the panel only refreshes the rectangles it is told: what the kept pictures cover, what they left and what was repainted round them are in the list as well)
            drawn.iter().map(|r| SwRect::new(r.x, r.y, r.w, r.h)).chain(touched.iter().copied()).chain(also).collect()
            };
            let t0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            publish();
            let outcome = self.presenter.end_frame(&changed);
            if matches!(outcome, Outcome::Presented) {
                self.front = f.draw as usize & 1;
            }
            self.present_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(t0);
            for note in self.presenter.take_notes() {
                match note {
                    Note::FenceAbandoned => metallium_driver_rt::println!("[window-service] the display driver did not finish a frame: presents are synchronous from now on"),
                    Note::FlipRefused(why) => metallium_driver_rt::println!("[window-service] the display driver does not flip ({why:?}): one scanout buffer from now on"),
                }
            }
            match outcome {
                Outcome::Presented => {
                    self.frames_total = self.frames_total.wrapping_add(1);
                    if self.rec_on && self.rec.len() < 45 {
                        self.record_frame();
                    }
                    return;
                }
                Outcome::Redraw => continue,
                Outcome::FellBack => {
                    self.service.damage_all();
                    return;
                }
            }
        }
    }

    /// Wait before the next step: briefly while things happen, longer once nothing has for a while.
    pub fn pause(&mut self, busy: bool) {
        let now = now_ms();
        if busy {
            self.idle_since = now;
            svc(SLEEP_US, 500, 0, 0, 0, 0);
        } else if now.saturating_sub(self.idle_since) < 250 {
            svc(SLEEP_US, 2000, 0, 0, 0, 0);
        } else {
            // idle for a while: sleep in the input driver, so a key or a touch is seen at once (short, because requests from programs wait meanwhile)
            let t0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            let (st, rep) = call(self.cfg.input, [INPUT_WAIT, 10, 0]);
            if st == 0 && rep[0] & 0xFF != 0 {
                self.waiting = rep;
            } else if svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(t0) < 2_000_000 {
                svc(SLEEP, 1, 0, 0, 0, 0);
            }
        }
    }
}

/// The screen task as the window service. Does not return.
pub fn run(cfg: Config) {
    let mut os = Os::new(cfg);
    loop {
        let busy = os.step();
        os.pause(busy);
    }
}
