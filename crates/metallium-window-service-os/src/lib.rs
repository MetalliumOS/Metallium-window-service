//! The window service on Metallium-OS.
//!
//! [`run`] is the screen task's loop: it serves the display endpoint (a call from a program is a window request, answered at once), reads the input driver, drops the windows
//! of programs that ended, and shows each frame [`WindowService::compose_scene`] drew (by the GPU, or by the CPU where the display driver keeps no pictures) through the
//! display driver (flush, asynchronous flush or flip: `metallium-surface`).
//! A program's session page is a shared-memory object this task makes and gives to the program's task when it says HELLO.
//!
//! This crate has the `unsafe`: memory the kernel mapped at an address is turned into slices. Programs write that memory too, so only whole words are read or written, and
//! everything read from it is checked by the service.
#![no_std]
#![allow(unsafe_code)]
extern crate alloc;

use alloc::vec::Vec;
use metallium_driver_rt::proto::gpu::{GPU_FLUSH2, GPU_INFO};
use metallium_driver_rt::proto::input::{ev, INPUT_ACTIVE, INPUT_POLL, INPUT_SWITCH, INPUT_WAIT};
/// The input driver's `INPUT_TTYS` and `INPUT_SWITCH`'s "back" (Metallium-kernel `proto.rs`; newer than the pinned copy of that crate).
const INPUT_TTYS: u64 = 79;
const SWITCH_BACK: u64 = 0x100;
use metallium_driver_rt::{call, mem_map, svc, va, CAP_GRANT, CAP_REVOKE, CLOCK, IPC_RECV, IPC_REPLY, MEM_MAP, SLEEP, SLEEP_US, SYSINFO};
use metallium_surface::{copy_rect, BufferDesc, Format, Note, Outcome, Presenter, Proto, Rect as SwRect, Transport};
use metallium_window_proto::{op, ring, session, Phase, Theme, E_EXIST, E_INVAL, E_LOGIN, E_NOENT, E_NOSPC, E_PERM};
use metallium_window_service::{Pages, SceneGpu, SoftFrame, SoftScene, WindowService};

const SHM_CREATE: u64 = 37;
const SYS_POWER: u64 = 42;
/// The lock screen's client id: the window service's own client (`metallium-lock`), run in this task. No task has this id, so no program can be it; it alone has
/// the lock-screen role.
const LOCK_CLIENT: u32 = 0xFFFF_FF00;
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
/// The back buffer's number in the display driver's drawing ops.
const GPU_BACK_ID: u64 = 4;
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
/// The debug recorder (`record_frame`): every REC_SCALE'th pixel each way of the composed frame, and at most REC_FRAMES frames of a gesture.
const REC_SCALE: usize = 4;
const REC_FRAMES: usize = 100;
/// Frame pacing (`render_frame`): the time between presents to aim for, the recent cost of a frame (draw and present), and when the last one was presented (ns).
const PACE_PERIOD_NS: u64 = 16_000_000;
static PACE_COST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(8_000_000);
/// While the screen moves, input is taken this long before the next frame has to start: time for the program it goes to to draw its answer into the same frame.
const ANSWER_NS: u64 = 5_000_000;

/// When the next frame has to start, while the screen is moving (the last was presented less than 60 ms ago): so that its presenting comes about a refresh after it.
fn frame_due(now: u64) -> Option<u64> {
    use core::sync::atomic::Ordering::Relaxed;
    let end = PACE_LAST_END.load(Relaxed);
    (now.saturating_sub(end) < 60_000_000).then(|| end.saturating_add(PACE_PERIOD_NS).saturating_sub(PACE_COST.load(Relaxed)))
}
static PACE_LAST_END: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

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
    /// The data store's endpoint (`proto::volume`): whether the volume is open, before the login screen is shown. 0 if there is none.
    pub store: u64,
}

/// What the screen task hands over once a session has started (`login_then_run`): the display endpoint the session's programs call, its program manager, the power
/// right and the manager's control endpoint (as `metallium_desktop_run` has them).
#[derive(Clone, Copy, Debug, Default)]
pub struct Session {
    pub display: u64,
    pub manager: u32,
    pub power: u64,
    pub control: u64,
}

// the session service's calls (Metallium-kernel `programs/src/bin/sessiond.rs`)
const SS_BEGIN: u64 = 1;
const SS_SECRET: u64 = 2;
const SS_LOGOUT: u64 = 3;
const SS_STATUS: u64 = 4;
/// `ACTIVE`: the newest session, `r[0] & 0xFF` 0 if there is one.
const SS_ACTIVE: u64 = 5;
/// `FROM`: the session a task logged in (`w1` the task): as `ACTIVE`.
const SS_FROM: u64 = 6;
/// `USERS`: the account at an index (`w0` bits 8..16): `[OK | uid << 8 | flags << 16, the name]`.
const SS_USERS: u64 = 13;
const SS_THEME_SET: u64 = 14;
const SS_THEME_GET: u64 = 15;
const SS_USB_SET: u64 = 16;
const SS_FILES: u64 = 17;
const SS_LOGS: u64 = 18;
/// The session service sets the wall clock from the machine's clock counter, and keeps the difference between the two; it keeps the time zone as well. How
/// often it is told the count and asked for the zone (ms).
const SS_CLOCK: u64 = 21;
const CLOCK_KEEP_MS: u64 = 10_000;
/// `CHILD` (`what << 8 | uid << 16`; 5: the sender's own session's blocked bits) and `APPS` (a child's apps, `stage << 8`).
const SS_CHILD: u64 = 19;
const SS_APPS: u64 = 20;
/// The screen task's slots for the Wi-Fi driver's pages (the board's platform grants them where there is Wi-Fi): its status page and its command
/// page, both with the right to give them on, to the Settings app only.
const SL_WIFI_STATUS: u64 = 27;
const SL_WIFI_CMD: u64 = 28;
const R_MAP_ONLY: u64 = 1 << 3;
/// The screen task's memory-control slot (the kernel gives it statistics and the right to push pages into the compressed swap store): used to compress the memory of apps
/// that have been out of sight for a while (`metallium_window_service::hibernate`).
const SL_MEMCTL: u64 = 31;
const MEMCTL: u64 = 18;
const MC_SWAP_OUT: u64 = 4;
/// `MC_SWAP_OUT` flags: evict without waiting for the pages to age; bits 8..: only pages of the task (value - 1).
const MCS_FORCE: u64 = 1;
/// Pages asked for in one call (about a millisecond of compressing), one call at most in each 20 ms step, and only in a step that drew nothing: the frames are not
/// held up by it.
const SQUEEZE_PAGES: u64 = 32;
const SS_ACT_LOGIN: u64 = 2;
const SS_OK: u64 = 0;
const SS_MORE: u64 = 4;
const SS_BUSY: u64 = 8;
const SS_ACT_CREATE: u64 = 1;
const SS_BAD: u64 = 1;
const SS_EXISTS: u64 = 2;
const SS_DENIED: u64 = 5;
use metallium_driver_rt::proto::volume::{state as vol, LFS_STATUS, LFS_UNLOCK, MORE as LFS_MORE};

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

/// Session pages in shared memory, and the windows' surfaces (`Obj::client` there is the window's id, kept apart from the pages by `surfaces`).
#[derive(Default)]
pub struct OsPages {
    objs: Vec<Obj>,
    surfaces: Vec<(Obj, u32, usize)>,
}

impl Pages for OsPages {
    fn create(&mut self, client: u32) -> bool {
        self.release(client);
        let slot = svc(SHM_CREATE, 1, 0, 0, 0, 0)[0] as i64;
        if slot < 0 {
            metallium_driver_rt::println!("[window-service] no page for client {client} ({slot}): {} held", self.objs.len() + self.surfaces.len());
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

    fn surface_make(&mut self, key: u32, client: u32, words: usize) -> bool {
        self.surface_drop(key);
        let pages = (words * 4).div_ceil(4096) as u64;
        let slot = svc(SHM_CREATE, pages, 0, 0, 0, 0)[0] as i64;
        if slot < 0 {
            metallium_driver_rt::println!("[window-service] no memory for a surface of {words} pixels ({slot})");
            return false;
        }
        let addr = svc(MEM_MAP, slot as u64, 0, 1, 0, 0)[0] as i64;
        if addr <= 0 {
            svc(CAP_REVOKE, slot as u64, 1, 0, 0, 0);
            return false;
        }
        self.surfaces.push((Obj { client: key, slot: slot as u64, addr: addr as usize, given: None }, client, words));
        true
    }

    fn surface(&mut self, key: u32) -> Option<&mut [u32]> {
        let (o, _, n) = self.surfaces.iter().find(|s| s.0.client == key)?;
        // SAFETY: `addr` is the writable mapping MEM_MAP made for this object (at least `words` words); it stays mapped until `surface_drop` takes the entry out (which needs
        // `&mut self`), so the slice, borrowed from `self`, cannot outlive it. The program writes the same memory: only words are read.
        Some(unsafe { words(o.addr, *n) })
    }

    fn surface_slot(&mut self, key: u32) -> u64 {
        let Some((o, client, _)) = self.surfaces.iter_mut().find(|s| s.0.client == key) else { return E_NOSPC };
        if *client == LOCK_CLIENT {
            return E_NOSPC;
        }
        if o.given.is_none() {
            let r = svc(CAP_GRANT, o.slot, *client as u64, R_MAP_WRITE, 0, 0)[0] as i64;
            if r < 0 {
                return r as u64;
            }
            o.given = Some(r as u64);
        }
        o.given.unwrap_or(E_NOSPC)
    }

    fn surface_drop(&mut self, key: u32) {
        if let Some(i) = self.surfaces.iter().position(|s| s.0.client == key) {
            let (o, _, _) = self.surfaces.remove(i);
            // (the object goes with every mapping of it: the app's too)
            svc(CAP_REVOKE, o.slot, 1, 0, 0, 0);
        }
    }

    fn slot(&mut self, client: u32) -> u64 {
        let Some(o) = self.objs.iter_mut().find(|o| o.client == client) else { return E_NOSPC };
        // (the lock screen is in this task: it reads the page where it is mapped, nothing is granted)
        if client == LOCK_CLIENT {
            return 0;
        }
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

/// `GPU_PICTURE` and `GPU_SCENE` (the display driver's window pictures and frames: see `docs/gpu-compositor.md`).
/// How long the screen stays on untouched until Settings says otherwise (seconds).
const SCREEN_TIMEOUT: u16 = 60;
/// The panel's brightness, `w1` percent (the display driver's `GPU_BACKLIGHT`, the board overlay's `user/src/gpu.rs`; it obeys the screen task only).
const GPU_BACKLIGHT: u64 = 42;
/// `w1` values of `GPU_BACKLIGHT` that switch the display itself off and on (a driver that does not know them refuses them as brightness).
const DISPLAY_OFF: u64 = 0x100;
const DISPLAY_ON: u64 = 0x101;
/// A quarter-size picture of the screen from the display driver, in the memory the kernel shares (slot `SNAP_SLOT`; the board's display driver's `GPU_SNAPSHOT`): the capture's source,
/// where reading the frame buffers from here costs 40 ms (they are write-combining).
const GPU_SNAPSHOT: u64 = 50;
/// How long the idle screen task waits in the input driver for a touch or a key (milliseconds; an event ends it at once). A program's request waits for it, so it is short.
const IDLE_WAIT_MS: u64 = 40;
const SNAP_SLOT: u64 = 20;

fn map_snapshot() -> Option<usize> {
    let a = svc(MEM_MAP, SNAP_SLOT, 0, 1, 0, 0)[0] as i64;
    (a > 0).then_some(a as usize)
}
const GPU_PICTURE: u64 = 48;
const GPU_SCENE: u64 = 49;
/// The picture id tried at the start, to see whether the display driver keeps pictures (the last one the scenes use).
const SCENE_PROBE: u8 = (metallium_window_service::SCENE_PICS - 1) as u8;

/// The scene path's link to the display driver: what is sent goes through the buffer being drawn (the scene's result replaces all of it at the end).
struct GpuScene<'a> {
    gpu: u64,
    draw: &'a mut [u32],
    buffer: u64,
    screen: (i32, i32),
    sent_px: u64,
    /// Time spent handing pictures to the display driver (ns).
    upload_ns: u64,
    /// The frame is the background moving and nothing else: it has time, and the driver draws it at a lower speed.
    ambient: bool,
}

impl GpuScene<'_> {
    fn upload_rows(&mut self, id: u8, at: (i32, i32), w: i32, h: i32, px: &[u32]) -> bool {
        let sw = self.screen.0;
        // (wider than the screen (a surface): in columns that fit the buffer's rows)
        if w > sw {
            let mut x0 = 0;
            while x0 < w {
                let cw = (w - x0).min(sw);
                let mut part = Vec::with_capacity((cw * h) as usize);
                for y in 0..h {
                    let from = (y * w + x0) as usize;
                    part.extend_from_slice(&px[from..from + cw as usize]);
                }
                if !self.upload_rows(id, (at.0 + x0, at.1), cw, h, &part) {
                    return false;
                }
                x0 += cw;
            }
            return true;
        }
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
        let t0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        let ok = self.upload_rows(id, at, w, h, px);
        self.upload_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(t0);
        ok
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
        let ok = matches!(call(self.gpu, [w0, (at * 4) as u64, n as u64 | (m as u64) << 16 | (self.ambient as u64) << 32]), (0, r) if r[0] == 0);
        if !ok {
            metallium_driver_rt::println!("[window-service] the display driver did not draw a scene of {n}");
        }
        ok
    }
}

/// The compositor on the machine, one step at a time.
pub struct Os {
    pub service: WindowService<OsPages>,
    cfg: Config,
    fb: &'static mut [u32],
    fb2: Option<&'static mut [u32]>,
    /// Where the CPU draws its scenes (cached memory: the glass reads what is under it, and the screen's buffers are slow to read), copied to the screen after each.
    /// Empty while the GPU draws them.
    shadow: Vec<u32>,
    /// The CPU's pictures, once it draws the scenes (`None`: the GPU does).
    soft: Option<SoftScene>,
    /// Times in a row the display driver refused a scene and the GPU's pictures were all given back for another try (before the CPU takes over).
    gpu_resets: u8,
    w: i32,
    presenter: Presenter<GpuLink>,
    idle_since: u64,
    last_tick: u64,
    last_squeeze: u64,
    /// Apps out of sight for a while, whose memory is to be compressed (`hibernate`), and the ones being compressed now with the pages pushed out so far.
    hib: metallium_window_service::hibernate::Hibernate,
    squeeze: Vec<(u32, u64)>,
    waiting: [u64; 3],
    /// Where the mouse is and whether its button is down (the driver reports them separately).
    mouse: (i32, i32, bool),
    /// A touchscreen has sent a finger: its driver sends each finger as a pointer too (for the console, which reads the pointer), and that copy is not a second pointer.
    touchscreen: bool,
    /// Time spent presenting (ns) since the last report, and when that was (ms).
    present_ns: u64,
    report_at: u64,
    /// Pixels sent to the GPU's pictures since the last report.
    scene_px: u64,
    /// Debug: a finger's moves while it is down (when it went down, the last move's time and x, moves, longest gap, largest step, frames at the start, x at the start, gaps over 30 ms).
    finger: (u64, u64, i32, u32, u64, i32, u32, i32, u32),
    frames_total: u32,
    /// Wrong passphrases in a row at the lock screen, and when (ms) the next try is allowed.
    verify_fails: u32,
    verify_after: u64,
    /// The Delete account screen was shown (Settings asked): only then is a `REMOVE_CONFIRM` passed on.
    remove_armed: bool,
    /// The account that screen deletes (its name in two words; zeros: the user's own).
    remove_target: [u64; 2],
    /// Time spent drawing scenes (ns) since the last report: the pictures brought up to date and the scene drawn (and, by the CPU, copied to the screen).
    copy_ns: u64,
    /// Of `copy_ns`, handing pictures to the display driver; and the slowest frame's drawing (ns).
    upload_ns: u64,
    slowest_ns: u64,
    /// This tty is behind another user's (the input driver's `INPUT_ACTIVE` says so): nothing is drawn until it comes to the front, and when (ms) that was last asked.
    hidden: bool,
    hidden_checked: u64,
    battery_checked: u64,
    /// The battery as last read, for the lock screen's status bar.
    power: Option<metallium_window_proto::Battery>,
    /// Whether the session service has been told the clock's count, and when it was last tried.
    clock_told: bool,
    clock_checked: u64,
    /// Screenshots (a debugging aid): the buffer on the screen, and whether the volume keys are down.
    front: usize,
    vol: u8,
    /// A recording of a finger the host typed (tracking id 10, `scripts/phone-ctl.py`): the frames put on the screen from its touch down to a moment after it lifts, an eighth of the size, and when the recording ends.
    rec: Vec<(u64, Vec<u16>)>,
    rec_on: bool,
    /// The screen capture a shell client asked for (`op::CAPTURE`): frames copied so far, when the last was, and whether a change is waiting for its turn.
    grab_seq: u32,
    grab_last: u64,
    grab_pending: bool,
    grab_on: bool,
    /// Where the driver's snapshot memory is mapped (read only), if the kernel made one.
    snap: Option<usize>,
    /// Whether the host's fingers are recorded (toggled by its finger at 40,0).
    rec_enabled: bool,
    rec_end: u64,
    /// The lock screen (`metallium-lock`), this task's own client `LOCK_CLIENT`: stepped after the programs' requests and the input of each step.
    lock: Option<metallium_lock::Lock>,
    /// Started before anybody was logged in (`login_then_run`): whether somebody has logged in since (the session is then asked of the screen task).
    logged_in: bool,
    /// What the machine was last told about file access over the cable.
    files_told: Option<bool>,
    /// The logged-in user's kept switch has been read.
    files_loaded: bool,
    /// The look the session service has kept for the login screen (`SS_THEME_SET`): what it holds, so that a change is sent once.
    theme_kept: Option<[u64; 4]>,
    /// When (ms) the lock screen last asked whether there is a session to switch to.
    switch_checked: u64,
    /// SystemUI asked for the Add user form: the lock screen client opens it at its next step.
    open_form: bool,
    /// While the data volume is locked (before login): the store's slot, to which the lock screen's passphrase goes (`LOCK_VERIFY`) instead of the session service.
    volume: u64,
    /// A user who is logged in already was typed at this login screen (their name): their screen comes to the front at the next step.
    busy_user: Option<[u64; 2]>,
}

/// Put the wallpaper behind the lock screen.
fn paper(os: &mut Os) {
    if let Some(mut l) = os.lock.take() {
        let r = l.show_wallpaper(&mut InProc { os: &mut *os });
        metallium_driver_rt::println!("[window-service] the login screen's wallpaper: {r:?}");
        os.lock = Some(l);
    }
}

/// The lock screen's way to the service: its requests are handled here directly, as a program's would be, with `LOCK_CLIENT` as the sender.
struct InProc<'a> {
    os: &'a mut Os,
}

impl metallium_window::Transport for InProc<'_> {
    fn call(&mut self, w: [u64; 3]) -> [u64; 3] {
        self.os.handle(LOCK_CLIENT, w)
    }
    fn page(&mut self, _slot: u64) -> Option<&mut [u32]> {
        self.os.service.pages().get(LOCK_CLIENT)
    }
    fn wait(&mut self, _slot: u64, _word: usize, _value: u32, _ticks: u64) {}
}

/// The screen's buffers are write-combining memory (nothing of them in the caches; the display driver does no cache maintenance on them): what this CPU wrote may
/// still be on its way to memory, so it waits for that before the driver or the GPU is asked to read them.
fn publish() {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a barrier only: no operands, no memory or registers changed.
    unsafe {
        core::arch::asm!("dsb sy", options(nostack))
    };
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
    /// The look the session service kept (the data volume is there before anybody logs in): the login screen is drawn in it, not in the default one.
    fn load_login_theme(&mut self) {
        if self.cfg.sessions == 0 {
            return;
        }
        let (a, b) = (call(self.cfg.sessions, [SS_THEME_GET, 0, 0]), call(self.cfg.sessions, [SS_THEME_GET | 1 << 8, 0, 0]));
        if let ((0, x), (0, y)) = (a, b) {
            if x[0] == SS_OK && y[0] == SS_OK {
                let w = [x[1], x[2], y[1], y[2]];
                self.theme_kept = Some(w);
                self.service.load_theme(w);
                metallium_driver_rt::println!("[window-service] the login screen shows the kept look");
            }
        }
    }

    /// A look the clients changed is given to the session service, which keeps it for the next boot's login screen (only a change is sent).
    fn keep_theme(&mut self) {
        if self.cfg.sessions == 0 || !self.logged_in {
            return;
        }
        let w = self.service.theme_words();
        if self.theme_kept == Some(w) || (self.theme_kept.is_none() && w == Theme::default().pack()) {
            return;
        }
        let ok = matches!(call(self.cfg.sessions, [SS_THEME_SET, w[0], w[1]]), (0, r) if r[0] == SS_OK) && matches!(call(self.cfg.sessions, [SS_THEME_SET | 1 << 8, w[2], w[3]]), (0, r) if r[0] == SS_OK);
        if ok {
            self.theme_kept = Some(w);
            metallium_driver_rt::println!("[window-service] the look is kept for the login screen");
        } else {
            self.theme_kept = Some(w);
            metallium_driver_rt::println!("[window-service] the session service did not keep the look");
        }
    }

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
        let service = WindowService::new(w, h, OsPages::default());
        let mut os = Os { gpu_resets: 0, theme_kept: None, service, cfg, fb, fb2, shadow: Vec::new(), soft: None, w, presenter, scene_px: 0, idle_since: 0, last_tick: 0, last_squeeze: 0, hib: metallium_window_service::hibernate::Hibernate::new(), squeeze: Vec::new(), waiting: [0; 3], mouse: (0, 0, false), touchscreen: false, present_ns: 0, report_at: 0, finger: (0, 0, 0, 0, 0, 0, 0, 0, 0), frames_total: 0, verify_fails: 0, verify_after: 0, remove_armed: false, remove_target: [0, 0], copy_ns: 0, upload_ns: 0, slowest_ns: 0, hidden: false, hidden_checked: 0, battery_checked: 0, clock_told: false, clock_checked: 0, power: None, front: 0, vol: 0, rec: Vec::new(), rec_on: false, grab_seq: 0, grab_last: 0, grab_pending: false, grab_on: false, snap: map_snapshot(), rec_enabled: false, rec_end: 0, lock: None, logged_in: true, switch_checked: 0, open_form: false, busy_user: None, volume: 0, files_told: None, files_loaded: false };
        // (on, whatever a window service before this one left; and off again after a minute with nobody there)
        let _ = call(os.cfg.gpu, [GPU_BACKLIGHT, DISPLAY_ON, 0]);
        os.service.set_screen_timeout(SCREEN_TIMEOUT);
        // (the GPU draws the scenes when the display driver keeps pictures, which needs the second buffer: it draws into the one not on the screen; else the CPU does)
        let gpu = os.fb2.is_some() && {
            let w0 = GPU_PICTURE | (SCENE_PROBE as u64) << 24;
            let made = matches!(call(os.cfg.gpu, [w0, 1 | 1 << 16, 0]), (0, r) if r[0] == 0);
            let _ = call(os.cfg.gpu, [GPU_PICTURE | 1 << 16 | (SCENE_PROBE as u64) << 24, 0, 0]);
            made
        };
        if !gpu {
            os.to_cpu();
        }
        metallium_driver_rt::println!("[window-service] frames: scenes drawn by the {} from window pictures", if gpu { "GPU" } else { "CPU (the display driver keeps no pictures)" });
        // the lock screen: this task's own client, the only one with the role
        if os.service.connect(LOCK_CLIENT, false) {
            os.service.set_lockscreen(LOCK_CLIENT, true);
            match metallium_lock::Lock::start(&mut InProc { os: &mut os }) {
                Ok(l) => {
                    os.lock = Some(l);
                    paper(&mut os);
                    metallium_driver_rt::println!("[window-service] the lock screen is up (in the window service)");
                }
                Err(e) => metallium_driver_rt::println!("[window-service] the lock screen did not start: {}", e.0),
            }
        }
        os
    }

    /// The lock screen takes what the service sent it and draws.
    /// Compress the memory of the apps that have been out of sight (see `hibernate`): new ones are queued, and one call of a few pages goes to the one being worked on.
    fn hibernate_step(&mut self, now: u64) {
        for c in self.hib.step(now, &self.service.app_visibility()) {
            if !self.squeeze.iter().any(|s| s.0 == c) {
                self.squeeze.push((c, 0));
            }
        }
        let Some(&(task, done)) = self.squeeze.first() else { return };
        // (a program that is shown again meanwhile is left alone: what it touches comes back by itself, and it must not lose pages it is using)
        let visible = self.service.app_visibility().iter().any(|&(c, shown)| c == task && shown);
        if visible || !task_alive(task) {
            self.squeeze.remove(0);
            return;
        }
        let r = svc(MEMCTL, SL_MEMCTL, MC_SWAP_OUT, SQUEEZE_PAGES, MCS_FORCE | (task as u64 + 1) << 8, 0);
        let n = r[0] as i64;
        if n > 0 {
            self.squeeze[0].1 += n as u64;
        } else {
            // (nothing more to push out, the store is full, or there is no memory control here: this app is done)
            if done > 0 {
                metallium_driver_rt::println!("[window-service] app task {task} out of sight: {done} pages compressed");
            }
            self.squeeze.remove(0);
        }
    }

    /// The time of day before any network has told it, and the time zone. A machine whose own clock only counts (`CLOCK_COUNTER`, a phone's power chip)
    /// has the difference between that count and the time of day kept by the session service, which is told the count: it sets the wall clock from the two
    /// at start, and keeps the difference right as the network (or anyone) sets the clock. Its answer has the zone chosen in Settings, which it keeps too.
    fn keep_clock(&mut self, now: u64) {
        if self.cfg.sessions == 0 {
            return;
        }
        // (a zone just chosen is kept at once, before the one kept is asked for again)
        if let Some(zone) = self.service.take_zone() {
            if !matches!(call(self.cfg.sessions, [SS_CLOCK | 1 << 8, zone as u64, 0]), (0, r) if r[0] == SS_OK) {
                metallium_driver_rt::println!("[window-service] the session service did not keep the time zone");
            }
        }
        // (the switch, and a time set by hand: done by the session service; the count is then sent at once, so that the time set is kept over a restart)
        for (set, value) in self.service.take_time_wants() {
            let action = if set { 3 } else { 2 };
            if !matches!(call(self.cfg.sessions, [SS_CLOCK | action << 8, value, 0]), (0, r) if r[0] == SS_OK) {
                metallium_driver_rt::println!("[window-service] the session service did not set the time");
            }
            self.clock_checked = 0;
        }
        // (not before the data can be read; until it has been told once, tried again soon)
        let every = if self.clock_told { CLOCK_KEEP_MS } else { 500 };
        if self.volume != 0 || (self.clock_checked != 0 && now < self.clock_checked + every) {
            return;
        }
        self.clock_checked = now.max(1);
        let counter = match call(self.cfg.input, [metallium_driver_rt::proto::input::CLOCK_COUNTER, 0, 0]) {
            (0, r) if r[0] == 1 => r[1],
            _ => 0,
        };
        if let (0, r) = call(self.cfg.sessions, [SS_CLOCK, counter, 0]) {
            // (answered is told: a console that is refused need not ask twice a second for ever)
            self.clock_told = true;
            if r[0] == SS_OK {
                self.service.load_zone(r[2] as u16);
                self.service.load_time_auto(r[1] & 2 == 0);
            }
        }
    }

    fn step_lock(&mut self) {
        let Some(mut l) = self.lock.take() else { return };
        let now = now_ms();
        // Switch user: shown while locked where somebody has a session (each session has a tty of its own, with this same screen: the next one comes to the
        // front). Not on the first login screen of the boot: the other ttys have no screen yet, and there would be no way back.
        if l.is_locked() && now >= self.switch_checked + 1000 {
            self.switch_checked = now;
            let someone = self.cfg.sessions != 0 && matches!(call(self.cfg.sessions, [SS_ACTIVE, 0, 0]), (0, r) if r[0] & 0xFF == 0);
            l.set_switch(someone && self.cfg.input != 0);
        }
        if core::mem::take(&mut self.open_form) {
            l.open_add_user(&mut InProc { os: self });
        }
        // Delete account (asked for in Settings): the screen that says what goes and asks for the passphrase; cancelled, the session is as it was
        if let Some(uid) = self.service.take_remove_user().filter(|_| self.logged_in && self.volume == 0) {
            let other = (uid != 0).then(|| self.account_name(uid)).flatten();
            if uid == 0 || other.is_some() {
                let raw = other.unwrap_or([0; 16]);
                self.remove_target = [u64::from_le_bytes(raw[..8].try_into().unwrap_or([0; 8])), u64::from_le_bytes(raw[8..].try_into().unwrap_or([0; 8]))];
                let name = core::str::from_utf8(&raw).unwrap_or("").trim_end_matches('\0');
                let shown: alloc::string::String = name.chars().enumerate().map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c }).collect();
                self.remove_armed = l.ask_remove(&mut InProc { os: self }, now, (uid != 0).then_some(shown.as_str()));
            }
        }
        // Switch account: the session ends, and the sign-in screen offers the accounts
        if self.service.take_sign_out() && self.logged_in {
            self.sign_out();
        }
        // the lock screen's status bar: the time, the battery and Wi-Fi
        let wall = svc(CLOCK, 1, 0, 0, 0, 0)[0] as i64;
        // (in the zone chosen in Settings)
        metallium_window::clock::set_zone(self.service.zone());
        let local = (wall > 0).then(|| metallium_window::clock::local(wall / 1_000_000_000));
        let time = local.map(|secs| metallium_window::clock::civil(secs).0);
        l.set_status(time, self.power, self.service.online());
        l.set_date(local);
        l.step(&mut InProc { os: self }, now);
        if l.take_remove_cancel() {
            self.remove_armed = false;
            self.service.unlock();
            l.end_remove(&mut InProc { os: self });
        }
        if l.take_switch() {
            // from a session's lock screen: to a login screen nobody is logged in at (another user logs in there); from a login screen: back where the user came from
            let to = if self.logged_in { self.free_tty().map_or(0, |t| 1 + t as u64) } else { SWITCH_BACK };
            self.switch_tty(to);
        }
        // a user who is logged in already, typed at this login screen: their own screen comes to the front (its lock screen), this one is cleared
        if let Some(name) = self.busy_user.take() {
            if let Some(t) = self.tty_of_user(name) {
                l.clear_login();
                self.switch_tty(1 + t as u64);
            }
        }
        self.lock = Some(l);
    }

    /// End the session this screen logged in (its programs end, the user's files are sealed again), then end this task: the kernel builds the window service again,
    /// clean of everything of that user, and it starts at the sign-in screen. Where the session cannot be ended, the machine restarts.
    fn sign_out(&mut self) {
        let me = svc(SYSINFO, 8, 0, 0, 0, 0)[1];
        if let (0, r) = call(self.cfg.sessions, [SS_FROM, me, 0]) {
            if r[0] & 0xFF == 0 && matches!(call(self.cfg.sessions, [SS_LOGOUT, (r[0] >> 8) & 0xFFFF, 0]), (0, a) if a[0] == SS_OK) {
                metallium_driver_rt::println!("[window-service] signed out: starting again at the sign-in screen");
                if let Some(power) = self.cfg.power {
                    svc(SYS_POWER, power, 3, 4, 0, 0); // (the cable sees no files from here on)
                }
                metallium_driver_rt::exit(0);
            }
        }
        metallium_driver_rt::println!("[window-service] the session did not end: the machine restarts");
        if let Some(power) = self.cfg.power {
            svc(SYS_POWER, power, 1, 0, 0, 0);
        }
    }

    /// The name of the account `uid`, as the session service has it.
    fn account_name(&self, uid: u32) -> Option<[u8; 16]> {
        for i in 0..64u64 {
            match call(self.cfg.sessions, [SS_USERS | i << 8, 0, 0]) {
                (0, r) if r[0] & 0xFF == SS_OK => {
                    if ((r[0] >> 8) & 0xFF) as u32 == uid {
                        let mut raw = [0u8; 16];
                        raw[..8].copy_from_slice(&r[1].to_le_bytes());
                        raw[8..].copy_from_slice(&r[2].to_le_bytes());
                        return Some(raw);
                    }
                }
                _ => break,
            }
        }
        None
    }

    /// Bring tty `to` to the front (`INPUT_SWITCH`'s `w1`: 0 the next, 1 + n tty n, `SWITCH_BACK` the one before).
    fn switch_tty(&mut self, to: u64) {
        let (st, r) = call(self.cfg.input, [INPUT_SWITCH, to, 0]);
        if st == 0 && r[0] == 0 {
            metallium_driver_rt::println!("[window-service] switch user: tty {} is in front", r[1]);
        } else if to != 0 {
            // (that one has no screen: the next one, as before)
            self.switch_tty(0);
        } else {
            metallium_driver_rt::println!("[window-service] switch user: no other screen to go to");
        }
    }

    /// Each tty's task (the input driver's `INPUT_TTYS`), `None` where there is none.
    fn tty_tasks(&self) -> [Option<u64>; 12] {
        let (st, r) = call(self.cfg.input, [INPUT_TTYS, 0, 0]);
        core::array::from_fn(|t| {
            let task = (r[t / 4] >> (16 * (t % 4))) & 0xFFFF;
            (st == 0 && task != 0 && task != 0xFFFF).then_some(task)
        })
    }

    /// The name (two words, as the session service gives it) of whoever logged in at `task`'s screen, if somebody did.
    fn session_at(&self, task: u64) -> Option<[u64; 2]> {
        match call(self.cfg.sessions, [SS_FROM, task, 0]) {
            (0, r) if r[0] & 0xFF == 0 => Some([r[1], r[2]]),
            _ => None,
        }
    }

    /// A tty with a screen nobody has logged in at, other than the one in front: the first after it.
    fn free_tty(&self) -> Option<usize> {
        let tasks = self.tty_tasks();
        let me = match call(self.cfg.input, [INPUT_ACTIVE, 0, 0]) {
            (0, r) => r[0] as usize % 12,
            _ => 0,
        };
        (1..12).map(|d| (me + d) % 12).find(|&t| tasks[t].is_some_and(|task| self.session_at(task).is_none()))
    }

    /// The tty whose screen `name` (two words) is logged in at.
    fn tty_of_user(&self, name: [u64; 2]) -> Option<usize> {
        let tasks = self.tty_tasks();
        (0..12).find(|&t| tasks[t].is_some_and(|task| self.session_at(task) == Some(name)))
    }

    /// The CPU draws the scenes from now on (the GPU keeps no pictures, or refused a scene): the windows' pictures are made again for it.
    /// `false` when there is no memory for the CPU's picture of the screen (the GPU goes on trying then: a panic here would restart the whole screen task and log the user out).
    fn to_cpu(&mut self) -> bool {
        let (w, h) = self.service.screen();
        let n = (w * h) as usize;
        let mut shadow: Vec<u32> = Vec::new();
        if shadow.try_reserve_exact(n).is_err() {
            metallium_driver_rt::println!("[window-service] no memory for the CPU's picture of the screen: staying on the GPU");
            self.gpu_resets = 0;
            self.service.scene_lost();
            return false;
        }
        shadow.resize(n, 0);
        self.shadow = shadow;
        self.soft = Some(SoftScene::default());
        self.service.scene_lost();
        true
    }

    /// Every picture the display driver holds for the scenes given back, and the service made to start from nothing (its ids and tiles).
    fn reset_gpu_pictures(&mut self) {
        let (w, h) = self.service.screen();
        let mut dummy = [0u32; 0];
        let mut g = GpuScene { gpu: self.cfg.gpu, draw: &mut dummy, buffer: 0, screen: (w, h), sent_px: 0, upload_ns: 0, ambient: false };
        for id in 0..metallium_window_service::SCENE_PICS {
            g.free(id as u8);
        }
        self.service.scene_lost();
    }

    /// `LOCK_VERIFY`: the lock screen's passphrase goes to the session service as the session's own screen task (this one: it logged the session in), which checks it against the user's key slot.
    /// A wrong one costs the key derivation's time there, and after three in a row the next tries are held off here, longer each time (the lock screen is told how long).
    /// `REMOVE_CONFIRM` (`remove`) is the same passphrase sent as the session service's REMOVE: right, it deletes the session's account and restarts the machine.
    /// Only after the Settings app asked for it and the screen that says what goes was shown (`remove_armed`).
    fn lock_verify(&mut self, sender: u32, n: usize, remove: bool) -> [u64; 3] {
        const ACT_REMOVE: u64 = 7;
        if remove && !(self.remove_armed && self.volume == 0 && self.cfg.sessions != 0) {
            return [E_PERM, 0, 0];
        }
        const OK: u64 = 0;
        const E_MORE: u64 = 4;
        const ACT_VERIFY: u64 = 6;
        if !self.service.is_lockscreen(sender) {
            return [E_PERM, 0, 0];
        }
        if (self.cfg.sessions == 0 && self.volume == 0) || n == 0 || n > 128 {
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
        if self.volume != 0 {
            // the data volume's passphrase: to the store, in chunks of 16 bytes (0 open, 1 wrong)
            let mut verdict = u64::MAX;
            let mut off = 0;
            while off < n {
                let end = (off + 16).min(n);
                let (a, b) = words(&secret[off..end]);
                match call(self.volume, [LFS_UNLOCK | (n as u64) << 8 | (off as u64) << 24, a, b]) {
                    (0, r) if r[0] == LFS_MORE && end < n => off = end,
                    (0, r) => {
                        verdict = r[0];
                        break;
                    }
                    _ => break,
                }
            }
            secret.iter_mut().for_each(|b| *b = 0);
            if verdict == 0 || verdict == 2 {
                // (open: by this, or already by someone else)
                metallium_driver_rt::println!("[window-service] the data volume is open");
                self.verify_fails = 0;
                self.verify_after = 0;
                self.volume = 0;
                self.service.unlock();
                return [0, 0, 0];
            }
            self.verify_fails += 1;
            let wait = if self.verify_fails >= 3 { (2_000u64 << (self.verify_fails - 3).min(5)).min(60_000) } else { 0 };
            self.verify_after = now_ms() + wait;
            return [if verdict == 1 { E_LOGIN } else { E_INVAL }, wait, 0];
        }
        // BEGIN names the action (the user is the session's own), then the secret follows in chunks of 16 bytes
        let mut ok = matches!(call(self.cfg.sessions, if remove { [1 | ACT_REMOVE << 8, self.remove_target[0], self.remove_target[1]] } else { [1 | ACT_VERIFY << 8, 0, 0] }), (0, r) if r[0] == OK);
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
            if remove {
                // (the screen stays. The user's own account: the session service restarts the machine; a child's: the lock screen then goes back to Settings)
                metallium_driver_rt::println!("[window-service] the account was deleted");
                return [0, 0, 0];
            }
            self.service.unlock();
            return [0, 0, 0];
        }
        self.verify_fails += 1;
        let wait = if self.verify_fails >= 3 { (2_000u64 << (self.verify_fails - 3).min(5)).min(60_000) } else { 0 };
        self.verify_after = now_ms() + wait;
        [if ok { E_LOGIN } else { E_INVAL }, wait, 0]
    }

    /// `LOGIN`: the login screen's name and passphrase go to the session service (this is the screen task: the session is this tty's). Logged in,
    /// the session is no longer locked, and the screen task is asked for it (`login_then_run`).
    fn login(&mut self, sender: u32, nl: usize, pl: usize) -> [u64; 3] {
        if !self.service.is_lockscreen(sender) {
            return [E_PERM, 0, 0];
        }
        if self.logged_in || self.cfg.sessions == 0 || nl == 0 || nl > 16 || pl == 0 || pl > 128 {
            return [E_INVAL, 0, 0];
        }
        let now = now_ms();
        if now < self.verify_after {
            return [E_LOGIN, self.verify_after - now, 0];
        }
        let mut both = [0u8; 144];
        let got = self.service.pages().get(sender).map_or(0, |p| ring::scratch_read(p, nl + pl, &mut both[..nl + pl]));
        if got != nl + pl {
            return [E_INVAL, 0, 0];
        }
        let mut raw = [0u8; 16];
        raw[..nl].copy_from_slice(&both[..nl]);
        let name = [u64::from_le_bytes(raw[..8].try_into().unwrap_or([0; 8])), u64::from_le_bytes(raw[8..].try_into().unwrap_or([0; 8]))];
        let answer = session_login(self.cfg.sessions, &both[..nl], &both[nl..nl + pl]);
        both.iter_mut().for_each(|b| *b = 0);
        if answer == SS_BUSY {
            // (that user is logged in already, on another tty: the session service says so before it looks at the passphrase. Not counted as a wrong try.
            // That user's screen comes to the front at the next step)
            self.busy_user = Some(name);
            return [E_EXIST, 0, 0];
        }
        if answer == SS_OK {
            self.verify_fails = 0;
            self.verify_after = 0;
            self.logged_in = true;
            self.service.unlock();
            // (the session's programs are starting: nothing is to redraw the screen but them)
            self.service.rest_particles(4000);
            metallium_driver_rt::println!("[window-service] logged in at the login screen");
            return [0, 0, 0];
        }
        self.verify_fails += 1;
        let wait = if self.verify_fails >= 3 { (2_000u64 << (self.verify_fails - 3).min(5)).min(60_000) } else { 0 };
        self.verify_after = now_ms() + wait;
        [E_LOGIN, wait, 0]
    }

    /// `CREATE_USER`: the Add user form's name and passphrase go to the session service, which makes the account if this task's session is an administrator's;
    /// before anybody is logged in, the setup screen's, only while there is no account (the session service makes the first one for anyone: the administrator).
    fn create_user(&mut self, sender: u32, nl: usize, pl: usize) -> [u64; 3] {
        if !self.service.is_lockscreen(sender) {
            return [E_PERM, 0, 0];
        }
        if self.cfg.sessions == 0 || nl == 0 || nl > 16 || pl == 0 || pl > 128 {
            return [E_INVAL, 0, 0];
        }
        if !self.logged_in && accounts(self.cfg.sessions) != 0 {
            return [E_PERM, 0, 0];
        }
        let mut both = [0u8; 144];
        let got = self.service.pages().get(sender).map_or(0, |p| ring::scratch_read(p, nl + pl, &mut both[..nl + pl]));
        if got != nl + pl {
            return [E_INVAL, 0, 0];
        }
        // (an account added from a session is a child's: role 2; the first, made at set-up, is the administrator's)
        let role = if self.logged_in { 2 << 8 } else { 0 };
        let r = session_call(self.cfg.sessions, SS_ACT_CREATE | role, &both[..nl], &both[nl..nl + pl]);
        both.iter_mut().for_each(|b| *b = 0);
        match r[0] & 0xFF {
            SS_OK => {
                metallium_driver_rt::println!("[window-service] a user was added (uid {})", (r[0] >> 8) & 0xFFFF);
                [0, r[1], r[2]]
            }
            SS_EXISTS => [E_EXIST, 0, 0],
            SS_DENIED => [E_PERM, 0, 0],
            SS_BAD => [E_INVAL, 0, 0],
            _ => [E_NOSPC, 0, 0],
        }
    }

    fn handle(&mut self, sender: u32, w: [u64; 3]) -> [u64; 3] {
        let (o, _, arg) = metallium_window_proto::split0(w[0]);
        if o >= op::MGR_FIRST {
            // the program manager's calls: only the manager, to say which program is the shell, the launcher or the lock screen, and which app is in front
            if Some(sender) == self.cfg.manager && o == op::MGR_SET_FRONT {
                self.service.set_front(if w[1] == 0 { None } else { Some(w[1] as u32) });
                return [0, 0, 0];
            }
            if Some(sender) == self.cfg.manager && o == op::MGR_APPS && self.cfg.sessions != 0 {
                return match call(self.cfg.sessions, [SS_APPS | (arg & 0xFF) << 8, w[1], w[2]]) {
                    (0, r) if r[0] == SS_OK => [0, 0, 0],
                    _ => [E_INVAL, 0, 0],
                };
            }
            return if Some(sender) == self.cfg.manager && o == op::MGR_SET_SHELL {
                // (the role: 0 none, 1 the desktop, a shell client, 2 the launcher, 3 the lock screen, 4 the Settings app)
                self.service.connect(w[1] as u32, arg == 1);
                self.service.set_shell(w[1] as u32, arg == 1);
                self.service.set_launcher(w[1] as u32, arg == 2);
                self.service.set_settings(w[1] as u32, arg == 4);
                // (the lock screen is the window service's own, `LOCK_CLIENT`: a program is never given the role)
                self.service.set_lockscreen(w[1] as u32, false);
                if arg == 3 {
                    metallium_driver_rt::println!("[window-service] task {}: the lock-screen role is the window service's own, not given", w[1]);
                }
                [0, 0, 0]
            } else {
                [E_PERM, 0, 0]
            };
        }
        if !self.service.is_connected(sender) && !self.service.connect(sender, false) {
            metallium_driver_rt::println!("[window-service] client {sender} refused: no room ({} clients)", self.service.client_ids().len());
            return [E_NOSPC, 0, 0];
        }
        if o == op::LOCK_VERIFY {
            return self.lock_verify(sender, arg as usize, false);
        }
        if o == op::REMOVE_CONFIRM {
            return self.lock_verify(sender, arg as usize, true);
        }
        if o == op::LOGIN {
            return self.login(sender, (arg & 0xFF) as usize, ((arg >> 8) & 0xFF) as usize);
        }
        if o == op::ADD_USER {
            // (SystemUI's or Settings' Add user: the form is the lock screen client's, opened at its next step)
            if !self.service.may_set(sender) {
                return [E_PERM, 0, 0];
            }
            if self.cfg.sessions == 0 || !self.logged_in || self.lock.is_none() {
                return [E_INVAL, 0, 0];
            }
            self.open_form = true;
            return [0, 0, 0];
        }
        if o == op::CREATE_USER {
            return self.create_user(sender, (arg & 0xFF) as usize, ((arg >> 8) & 0xFF) as usize);
        }
        if o == op::WIFI {
            // (the Settings app's Wi-Fi page and the system UI, which joins a saved network again: the pages they read and write; this task never touches them)
            if !self.service.may_set(sender) {
                return [E_PERM, 0, 0];
            }
            let st = svc(CAP_GRANT, SL_WIFI_STATUS, sender as u64, R_MAP_ONLY, 0, 0)[0] as i64;
            if st < 0 {
                return [E_NOENT, 0, 0];
            }
            let cmd = svc(CAP_GRANT, SL_WIFI_CMD, sender as u64, R_MAP_WRITE, 0, 0)[0] as i64;
            if cmd < 0 {
                return [E_NOENT, 0, 0];
            }
            return [0, st as u64, cmd as u64];
        }
        if o == op::CHILD {
            if !self.service.is_settings(sender) || self.service.is_locked() || !self.logged_in || self.cfg.sessions == 0 {
                return [E_PERM, 0, 0];
            }
            use metallium_window_proto::child::{ALLOW, BLOCK};
            // (allow again is block with bit 16 of the uid)
            let what = (arg & 0xFF) as u8;
            let (what, allow) = if what == ALLOW { (BLOCK, 1u64 << 16) } else { (what.min(BLOCK), 0) };
            let uid = (arg >> 8) & 0xFFFF;
            return match call(self.cfg.sessions, [SS_CHILD | (what as u64) << 8 | (uid | allow) << 16, w[1], w[2]]) {
                (0, r) if r[0] & 0xFF == SS_OK => [r[0] & !0xFF, r[1], r[2]],
                _ => [E_PERM, 0, 0],
            };
        }
        if o == op::USERS {
            // (the accounts for Settings: names and roles only, asked of the session service as the task that logged this tty's session in)
            // (and of the lock screen, before anybody is logged in: it offers them)
            let lock = self.service.is_lockscreen(sender);
            if !lock && !self.service.may_set(sender) {
                return [E_PERM, 0, 0];
            }
            if self.cfg.sessions == 0 || !lock && !self.logged_in {
                return [E_INVAL, 0, 0];
            }
            return match call(self.cfg.sessions, [SS_USERS | (arg & 0xFF) << 8, 0, 0]) {
                (0, r) if r[0] & 0xFF == SS_OK => [r[0] & !0xFF, r[1], r[2]],
                _ => [E_NOENT, 0, 0],
            };
        }
        let r = self.service.request(sender, w);
        if (o == op::CREATE || o == op::HELLO) && (r[0] as i64) < 0 {
            metallium_driver_rt::println!("[window-service] client {sender}: op {o} failed ({}), {} clients", r[0] as i64, self.service.client_ids().len());
        }
        r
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
            ev::MOVE | ev::BUTTON if self.touchscreen => {}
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
                if !self.touchscreen && self.mouse.2 {
                    // (the copy of the first finger came before the finger itself: its press ends here, or it would stay down)
                    self.mouse.2 = false;
                    self.service.pointer(0, Phase::Cancel, self.mouse.0, self.mouse.1);
                }
                self.touchscreen = true;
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
        self.keep_theme();
        // (the screen moving: the frame's own time is waited for here, before the input, not after it, so that what is drawn shows where the finger is now, and
        // what a program answers to it. Waiting after, every scroll was a frame behind the finger)
        let due = frame_due(svc(CLOCK, 0, 0, 0, 0, 0)[0]);
        if let Some(due) = due {
            let now = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            let at = due.saturating_sub(ANSWER_NS);
            if now < at {
                svc(SLEEP_US, (at - now) / 1000, 0, 0, 0, 0);
            }
        }
        let mut touched = false;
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
            touched = true;
            for e in rep[1..1 + n.min(2)].iter() {
                self.input(*e);
            }
        }
        // (a program changes several windows for one frame with a request each, every one waiting for its answer: once something came, a moment more is given for the rest
        // before the frame is drawn, or each of them waited for a frame of its own: the pages of the home screen moved at a quarter of the screen's rate)
        let (mut last, start) = (0u64, svc(CLOCK, 0, 0, 0, 0, 0)[0]);
        // (input just went to a program: its answer is waited for, until the frame has to start, so that it is in this frame)
        let until = if touched { due.unwrap_or(0).max(start + 3_000_000).min(start + ANSWER_NS) } else { 0 };
        // (before a session there is no display endpoint: slot 0 is the screen task's own, the conductor's messages to it are not ours)
        while self.cfg.display != 0 {
            let r = svc(IPC_RECV, self.cfg.display, 1, 0, 0, 0);
            let st = r[0] as i64;
            if st == E_AGAIN || st < 0 {
                let now = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                if st == E_AGAIN && last != 0 && now.saturating_sub(last) < 400_000 && now.saturating_sub(start) < 3_000_000 {
                    core::hint::spin_loop();
                    continue;
                }
                // (nothing yet, or a program between two of its requests)
                if st == E_AGAIN && now < until && (last == 0 || now.saturating_sub(last) < 1_500_000) {
                    svc(SLEEP_US, 200, 0, 0, 0, 0);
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
        // programs that ended: their windows go (every 20 ms)
        let now = now_ms();
        if now.saturating_sub(self.last_tick) >= 20 {
            self.last_tick = now;
            for c in self.service.client_ids() {
                if c != LOCK_CLIENT && !task_alive(c) {
                    self.service.disconnect(c);
                    busy = true;
                }
            }
        }
        // (before the lock screen's step: the first picture of it has the time, where it can be had)
        self.keep_clock(now);
        self.step_lock();
        // the brightness a shell client set (the display driver's `GPU_BACKLIGHT`: it obeys the screen task, which this is), the latest of a step's only
        if let Some(p) = self.service.take_brightness() {
            let _ = call(self.cfg.gpu, [GPU_BACKLIGHT, p as u64, 0]);
        }
        // the "USB control" switch: the kernel holds it (`POWER` op 3, with the power right); told what the Settings app asked, then read back
        if let Some(power) = self.cfg.power {
            // ("Restart to fastboot" in Developer options: `POWER` op 2)
            if self.service.take_boot_loader() {
                svc(SYS_POWER, power, 2, 0, 0, 0);
            }
            // ("Restart" and "Shut down" there: `POWER` ops 1 and 0)
            if let Some(again) = self.service.take_power() {
                svc(SYS_POWER, power, again as u64, 0, 0, 0);
            }
            let want = self.service.take_usb_control();
            if let Some(on) = want {
                svc(SYS_POWER, power, 3, on as u64, 0, 0);
                // the session service remembers it over restarts
                if !matches!(call(self.cfg.sessions, [SS_USB_SET | (on as u64) << 8, 0, 0]), (0, r) if r[0] == SS_OK) {
                    metallium_driver_rt::println!("[window-service] the session service did not keep the USB control switch");
                }
            }
            if want.is_some() || now.saturating_sub(self.battery_checked) >= 2000 {
                let r = svc(SYS_POWER, power, 3, 2, 0, 0)[0] as i64;
                self.service.set_usb_control((r >= 0).then_some(r == 1));
            }
        }
        // access to the user's files over the cable (`POWER` op 3, 4 off and 5 on): only while somebody is logged in and the session is not locked
        if let Some(power) = self.cfg.power {
            // (the session service remembers the switch for each account)
            if !self.logged_in {
                self.service.end_usb_files();
                self.service.set_limits(0);
                self.files_loaded = false;
            } else if self.cfg.sessions != 0 {
                if !self.files_loaded {
                    if let (0, r) = call(self.cfg.sessions, [SS_FILES | 2 << 8, 0, 0]) {
                        if r[0] == SS_OK {
                            self.files_loaded = true;
                            self.service.load_usb_files(r[1] == 1);
                            if let (0, m) = call(self.cfg.sessions, [SS_CHILD | 5 << 8, 0, 0]) {
                                self.service.set_limits(if m[0] == SS_OK { m[1] } else { 0 });
                            }
                        }
                    }
                    if let (0, r) = call(self.cfg.sessions, [SS_LOGS | 2 << 8, 0, 0]) {
                        self.service.load_logs(r[0] == SS_OK && r[1] == 1);
                    }
                }
                if let Some(on) = self.service.take_logs() {
                    if !matches!(call(self.cfg.sessions, [SS_LOGS | (on as u64) << 8, 0, 0]), (0, r) if r[0] == SS_OK) {
                        self.service.load_logs(!on);
                        metallium_driver_rt::println!("[window-service] the session service did not keep the logs switch");
                    }
                }
                if let Some(on) = self.service.take_usb_files() {
                    if !matches!(call(self.cfg.sessions, [SS_FILES | (on as u64) << 8, 0, 0]), (0, r) if r[0] == SS_OK) {
                        metallium_driver_rt::println!("[window-service] the session service did not keep the storage access switch");
                    }
                }
            }
            let allowed = self.service.usb_files_allowed();
            if self.files_told != Some(allowed) {
                self.files_told = Some(allowed);
                svc(SYS_POWER, power, 3, 4 + allowed as u64, 0, 0);
            }
        }
        // the battery, for `op::BATTERY` (the input driver answers from what it last read)
        if now.saturating_sub(self.battery_checked) >= 2000 {
            self.battery_checked = now;
            if let (0, r) = call(self.cfg.input, [metallium_driver_rt::proto::input::POWER_STATUS, 0, 0]) {
                self.service.set_battery(r);
                self.power = metallium_window_proto::Battery::from_words(r[0], (r[1] & 0xFFFF_FFFF) | (r[2] & 0xFFFF) << 32);
            }
        }
        // a haptic buzz (the input driver's `VIBRATE`: a machine without a motor answers "none")
        if let Some((ms, pct)) = self.service.take_vibrate() {
            let _ = call(self.cfg.input, [metallium_driver_rt::proto::input::VIBRATE, ms as u64, pct as u64]);
        }
        // apps and the home screen opening and closing fade (`WindowService::animate`): the next frame is wanted while one does
        if self.service.animate(now_ms()) {
            busy = true;
        }
        // (whether this tty is in front, every half second: one behind draws nothing, its clock ticking included, which by the CPU cost a quarter of a second each time;
        // brought to the front it draws everything again)
        if now.saturating_sub(self.hidden_checked) >= 500 {
            self.hidden_checked = now;
            let hidden = matches!(call(self.cfg.input, [INPUT_ACTIVE, 0, 0]), (0, r) if r[2] == 1 && r[1] == 0);
            if self.hidden && !hidden {
                self.service.damage_all();
                // (the display is this screen's again: on, whatever it was)
                self.service.wake();
                let _ = call(self.cfg.gpu, [GPU_BACKLIGHT, DISPLAY_ON, 0]);
            }
            self.hidden = hidden;
        }
        // (off at once; on only after the frame for it is drawn, so that what was there before the lock is not seen. A screen behind another's leaves the display alone)
        let switch = self.service.take_screen().filter(|_| !self.hidden);
        if switch == Some(false) {
            let _ = call(self.cfg.gpu, [GPU_BACKLIGHT, DISPLAY_OFF, 0]);
            metallium_driver_rt::println!("[window-service] screen off");
        }
        if self.service.needs_frame() && !self.hidden {
            let idle = self.service.take_particles_frame();
            self.render_frame(idle);
            busy |= !idle;
        }
        if switch == Some(true) {
            let _ = call(self.cfg.gpu, [GPU_BACKLIGHT, DISPLAY_ON, 0]);
            metallium_driver_rt::println!("[window-service] screen on");
        }
        // apps out of sight for a while: their memory is compressed, a call of a few pages in a step that had nothing else to do, until none is left
        if !busy && now.saturating_sub(self.last_squeeze) >= 20 {
            self.last_squeeze = now;
            self.hibernate_step(now);
        }
        // (a screen capture: the last change of a moving screen is copied when its turn comes, though nothing is drawn any more)
        let grabbing = self.service.grabbing();
        if grabbing && !self.grab_on {
            self.grab_pending = true; // (a capture has just begun: the screen as it is now is its first frame)
        }
        self.grab_on = grabbing;
        if self.grab_pending {
            if grabbing {
                busy = true;
                self.grab_frame();
            } else {
                self.grab_pending = false;
            }
        }
        if self.rec_on && self.rec_end != 0 && now_ms() >= self.rec_end {
            self.rec_on = false;
            self.rec_end = 0;
            self.dump_recording();
        }
        // where the time goes, every 5 s in which frames were drawn
        if now.saturating_sub(self.report_at) >= 5000 {
            self.report_at = now;
            let s = self.service.take_stats();
            if s.frames > 0 {
                let ms = |ns: u64| ns / 1_000_000;
                metallium_driver_rt::println!(
                    "[window-service] {} frames by the {}: drawing {} ms (slowest {} ms; {} ms handing pictures over; {} kpx of pictures drawn again, {} kpx sent), presenting {} ms",
                    s.frames,
                    if self.soft.is_some() { "CPU" } else { "GPU" },
                    ms(self.copy_ns),
                    ms(self.slowest_ns),
                    ms(self.upload_ns),
                    s.redrawn_px / 1000,
                    self.scene_px / 1000,
                    ms(self.present_ns)
                );
            }
            self.present_ns = 0;
            self.copy_ns = 0;
            self.upload_ns = 0;
            self.slowest_ns = 0;
            self.scene_px = 0;
        }
        busy
    }

    /// A screenshot into the log, an eighth of the size: `[shot] begin <buffer> <width> <height>` then `[shot] <row> <x> <hex>` lines (4 hex digits a pixel, RGB 5-6-5) and `[shot] end`.
    /// `scripts/phone-shot.py` makes a picture of them. `both`: the buffer that is not on the screen too. The log is the only way out of the phone, so this is slow (a few seconds).
    fn screenshot(&mut self, both: bool) {
        if !SCREEN_DEBUG {
            return;
        }
        let (w, h) = (self.w as usize, self.service.screen().1 as usize);
        // the buffer on the screen, the CPU's picture (when it draws), and with `both` the buffer that is not on the screen; an eighth of the size
        // (the log drops lines when a lot is sent at once: each line waits a millisecond)
        let step = 8;
        let mut order: alloc::vec::Vec<(usize, &str)> = alloc::vec![(self.front, "front")];
        if !self.shadow.is_empty() {
            order.push((2, "shadow"));
        }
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
        let mut f = Vec::with_capacity((w / REC_SCALE) * (h / REC_SCALE));
        for row in 0..h / REC_SCALE {
            for x in 0..w / REC_SCALE {
                let p = buf[row * REC_SCALE * w + x * REC_SCALE];
                f.push((((p >> 8) & 0xF800) | ((p >> 5) & 0x07E0) | ((p >> 3) & 0x001F)) as u16);
            }
        }
        self.rec.push((now_ms(), f));
    }

    /// A frame of the screen capture (`op::CAPTURE`): the picture on the screen, half the size each way (2x2 averaged), into the shared memory, if the least time since the last is up
    /// (else it stays pending: `step` comes back to it). The frame goes in the half the client is not reading, then the header says which.
    fn grab_frame(&mut self) {
        let now = now_ms();
        if now.saturating_sub(self.grab_last) < metallium_window_proto::CAPTURE_MIN_MS {
            return;
        }
        let t_start = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        let (w, h) = (self.w as usize, self.service.screen().1 as usize);
        let buf: &[u32] = match self.fb2.as_deref() {
            Some(b) if self.front == 1 => b,
            _ => &*self.fb,
        };
        let Some((mem, (cw, ch))) = self.service.grab_memory() else {
            self.grab_pending = false;
            return;
        };
        let (cw, ch) = (cw as usize, ch as usize);
        if mem.len() < 8 + 2 * cw * ch || cw * 4 > w || ch * 4 > h || w % 4 != 0 {
            self.grab_pending = false;
            return;
        }
        let seq = self.grab_seq.wrapping_add(1);
        let half = (seq & 1) as usize;
        let out = &mut mem[8 + half * cw * ch..8 + (half + 1) * cw * ch];
        // the display driver's snapshot (a quarter of the size each way, from its cached view of the scanned-out buffer), if there is one
        let mut copied = false;
        if let Some(addr) = self.snap {
            let (st, reply) = call(self.cfg.gpu, [GPU_SNAPSHOT, 0, 0]);
            let st = if st == 0 { reply[0] as i64 } else { st };
            if st == 0 && (cw, ch) == (w / 4, h / 4) {
                // (what the driver wrote went out to memory; what this CPU's cache holds of the old picture is dropped first)
                metallium_driver_rt::dma::flush(addr, cw * ch * 4);
                // SAFETY: the snapshot memory (`OBJ_SNAPSHOT`, mapped at `addr`) holds `W / 4 * H / 4` words, which the driver has just written; `out` is that long.
                unsafe { core::ptr::copy_nonoverlapping(addr as *const u32, out.as_mut_ptr(), cw * ch) };
                copied = true;
            } else {
                metallium_driver_rt::println!("[window-service] the display driver gave no snapshot (status {st}): the capture reads the screen itself from now on");
                self.snap = None;
            }
        }
        let t_flushed = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        if !copied {
            // (the GPU wrote this memory: what the CPU's caches hold of it is dropped first)
            metallium_driver_rt::dma::flush(buf.as_ptr() as usize, w * h * 4);
            // (reading this memory is slow, about 85 ns a word, so a quarter of the size each way takes every 16th pixel, one read each: nothing is averaged)
            for y in 0..ch {
                let row = buf[(4 * y + 2) * w..(4 * y + 3) * w].as_ptr();
                for x in 0..cw {
                    // SAFETY: `4 * x + 1 < w` (`cw * 4 <= w`), inside the row.
                    out[y * cw + x] = unsafe { core::ptr::read_volatile(row.add(4 * x + 1)) } & 0x00FF_FFFF;
                }
            }
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        mem[1] = now as u32;
        mem[2] = half as u32;
        mem[3] = cw as u32;
        mem[4] = ch as u32;
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        mem[0] = seq;
        self.grab_seq = seq;
        self.grab_last = now;
        self.grab_pending = false;
        // where the time goes, every 50 frames: cache flush, copy; average and slowest (microseconds)
        let t_end = svc(CLOCK, 0, 0, 0, 0, 0)[0];
        let (fl, cp) = ((t_flushed - t_start) / 1000, (t_end - t_flushed) / 1000);
        use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static ACC: [AtomicU64; 5] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
        ACC[0].fetch_add(1, Relaxed);
        ACC[1].fetch_add(fl, Relaxed);
        ACC[2].fetch_add(cp, Relaxed);
        ACC[3].fetch_max(fl, Relaxed);
        ACC[4].fetch_max(cp, Relaxed);
        if ACC[0].load(Relaxed) >= 50 {
            let n = ACC[0].swap(0, Relaxed).max(1);
            metallium_driver_rt::println!("[window-service] capture: flush {} us (slowest {}), copy {} us (slowest {}) over {n} frames", ACC[1].swap(0, Relaxed) / n, ACC[3].swap(0, Relaxed), ACC[2].swap(0, Relaxed) / n, ACC[4].swap(0, Relaxed));
        }
    }

    /// The recording into the log: `[shot] begin 3 <w> <h> rec<n>_<ms since the first frame>` per frame, as `screenshot` writes them. Slow (about a second a frame): the screen waits.
    fn dump_recording(&mut self) {
        if !SCREEN_DEBUG {
            return;
        }
        let (w, h) = (self.w as usize / REC_SCALE, self.service.screen().1 as usize / REC_SCALE);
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

    fn render_frame(&mut self, ambient: bool) {
        let (w, h) = self.service.screen();
        // Pacing: the panel takes a frame every 16.7 ms, and one presented sooner than that after the last waits for the next refresh and makes the one after it late
        // (frames 11 ms and then 21 ms apart: judder). While the screen moves, a frame starts only when its presenting would be about 16 ms after the last one's, judging
        // by what the last frames cost.
        let start = {
            use core::sync::atomic::Ordering::Relaxed;
            let now = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            let due = PACE_LAST_END.load(Relaxed).saturating_add(PACE_PERIOD_NS).saturating_sub(PACE_COST.load(Relaxed));
            let moving = now.saturating_sub(PACE_LAST_END.load(Relaxed)) < 60_000_000;
            if moving && now < due {
                svc(SLEEP_US, (due - now) / 1000, 0, 0, 0, 0);
            }
            svc(CLOCK, 0, 0, 0, 0, 0)[0]
        };
        loop {
            let f = self.presenter.begin_frame();
            if f.everything {
                self.service.damage_all();
            }
            let to_draw: &mut [u32] = match self.fb2.as_deref_mut() {
                Some(fb2) if f.draw == 1 => fb2,
                _ => &mut *self.fb,
            };
            let c0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            let ok = match self.soft.as_mut() {
                None => {
                    // (the GPU draws the scene straight into the buffer being drawn)
                    let buffer = if f.draw == 1 { GPU_BACK_ID } else { 0 };
                    let mut g = GpuScene { gpu: self.cfg.gpu, draw: &mut *to_draw, buffer, screen: (w, h), sent_px: 0, upload_ns: 0, ambient };
                    let ok = self.service.compose_scene(&mut g);
                    self.scene_px += g.sent_px;
                    self.upload_ns += g.upload_ns;
                    ok
                }
                Some(soft) => {
                    // (the CPU draws it into the cached picture, which is then copied whole to the buffer being drawn)
                    let ok = self.service.compose_scene(&mut SoftFrame { soft, buf: &mut self.shadow, stride: self.w as usize, size: (w, h) });
                    copy_rect(&self.shadow, to_draw, self.w, w, h, SwRect::new(0, 0, w, h));
                    ok
                }
            };
            let took = svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(c0);
            self.copy_ns += took;
            self.slowest_ns = self.slowest_ns.max(took);
            if !ok {
                if self.soft.is_some() {
                    metallium_driver_rt::println!("[window-service] the CPU could not draw a scene");
                } else if self.gpu_resets < 3 {
                    // (most often no room among the pictures after many apps came and went: the pool is in pieces; every picture goes back and is made again, from the front)
                    self.gpu_resets += 1;
                    metallium_driver_rt::println!("[window-service] the display driver refused a scene: all pictures given back, try {}", self.gpu_resets);
                    self.reset_gpu_pictures();
                    continue;
                } else if self.to_cpu() {
                    metallium_driver_rt::println!("[window-service] the display driver keeps refusing scenes: the CPU draws them from now on");
                    continue;
                }
            }
            if ok {
                self.gpu_resets = 0;
            }
            let changed = alloc::vec![SwRect::new(0, 0, w, h)];
            let t0 = svc(CLOCK, 0, 0, 0, 0, 0)[0];
            publish();
            let outcome = self.presenter.end_frame(&changed);
            if matches!(outcome, Outcome::Presented) {
                self.front = f.draw as usize & 1;
            }
            self.present_ns += svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(t0);
            {
                use core::sync::atomic::Ordering::Relaxed;
                let end = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                let cost = end.saturating_sub(start).min(40_000_000);
                PACE_COST.store((PACE_COST.load(Relaxed) * 3 + cost) / 4, Relaxed);
                PACE_LAST_END.store(end, Relaxed);
            }
            // (debug: the time between one frame's presenting and the next's, while the screen is moving: in 2 ms buckets)
            if matches!(outcome, Outcome::Presented) {
                use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
                static LAST: AtomicU64 = AtomicU64::new(0);
                static BUCKETS: [AtomicU64; 20] = [const { AtomicU64::new(0) }; 20];
                let now = svc(CLOCK, 0, 0, 0, 0, 0)[0];
                let gap = now.saturating_sub(LAST.swap(now, Relaxed)) / 1_000_000;
                if gap < 150 {
                    BUCKETS[(((gap + 1) / 2) as usize).min(19)].fetch_add(1, Relaxed);
                    if BUCKETS.iter().map(|b| b.load(Relaxed)).sum::<u64>() >= 100 {
                        let v: [u64; 20] = core::array::from_fn(|i| BUCKETS[i].swap(0, Relaxed));
                        metallium_driver_rt::println!("[window-service] frame gaps in ms, rounded to 2 ms (0,2,4,...,36, over): {v:?}");
                    }
                }
            }
            for note in self.presenter.take_notes() {
                match note {
                    Note::FenceAbandoned => metallium_driver_rt::println!("[window-service] the display driver did not finish a frame: presents are synchronous from now on"),
                    Note::FlipRefused(why) => metallium_driver_rt::println!("[window-service] the display driver does not flip ({why:?}): one scanout buffer from now on"),
                }
            }
            match outcome {
                Outcome::Presented => {
                    self.frames_total = self.frames_total.wrapping_add(1);
                    if self.rec_on && self.rec.len() < REC_FRAMES {
                        self.record_frame();
                    }
                    if self.service.grabbing() {
                        self.grab_pending = true;
                        self.grab_frame();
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
            let (st, rep) = call(self.cfg.input, [INPUT_WAIT, IDLE_WAIT_MS, 0]);
            if st == 0 && rep[0] & 0xFF != 0 {
                self.waiting = rep;
            } else if svc(CLOCK, 0, 0, 0, 0, 0)[0].saturating_sub(t0) < 2_000_000 {
                // (the driver did not wait: this tty is not in front, another user's is. Nothing to see or touch here: look again a little later)
                svc(SLEEP, 5, 0, 0, 0, 0); // (ticks of 10 ms)
            }
        }
    }
}

/// The session service logs `name` in with `pass`: its answer (`SS_OK` logged in, `SS_BUSY` that user has a session already), `u64::MAX` if it could not be asked.
fn session_login(sessions: u64, name: &[u8], pass: &[u8]) -> u64 {
    session_call(sessions, SS_ACT_LOGIN, name, pass)[0]
}

/// An action of the session service on user `name` with secret `pass` (BEGIN with the action and the name, the acting session left 0: the one this task logged in; then
/// the secret in chunks of 16 bytes): the last reply, `[u64::MAX, 0, 0]` if it could not be asked.
fn session_call(sessions: u64, action: u64, name: &[u8], pass: &[u8]) -> [u64; 3] {
    let mut raw = [0u8; 16];
    raw[..name.len().min(16)].copy_from_slice(&name[..name.len().min(16)]);
    let w = |b: &[u8]| u64::from_le_bytes(b.try_into().unwrap_or([0; 8]));
    match call(sessions, [SS_BEGIN | action << 8, w(&raw[..8]), w(&raw[8..])]) {
        (0, r) if r[0] == SS_OK => {}
        (0, r) => return r,
        _ => return [u64::MAX, 0, 0],
    }
    for off in (0..pass.len()).step_by(16) {
        let mut chunk = [0u8; 16];
        let n = (pass.len() - off).min(16);
        chunk[..n].copy_from_slice(&pass[off..off + n]);
        let r = call(sessions, [SS_SECRET | (pass.len() as u64) << 8 | (off as u64) << 24, w(&chunk[..8]), w(&chunk[8..])]);
        chunk.iter_mut().for_each(|b| *b = 0);
        match r {
            (0, r) if r[0] == SS_MORE && off + n < pass.len() => {}
            (0, r) => return r,
            _ => return [u64::MAX, 0, 0],
        }
    }
    [u64::MAX, 0, 0]
}

/// How many accounts the session service has (0 if it cannot say).
fn accounts(sessions: u64) -> u64 {
    match call(sessions, [SS_STATUS, 0, 0]) {
        (0, r) => r[0],
        _ => 0,
    }
}

/// How the data volume is (`vol::*`), or `None` with no store to ask.
fn volume_state(cfg: &Config) -> Option<u64> {
    if cfg.store == 0 {
        return None;
    }
    match call(cfg.store, [LFS_STATUS, 0, 0]) {
        (0, r) => Some(r[0]),
        _ => Some(vol::DAMAGED),
    }
}

/// Whether the login screen is for here: a session service (without one, as in the conductor's test modes, there are no accounts to log in to). Whatever
/// the data volume is, the window service then has the screen: a locked one's passphrase is asked for first, a damaged one is said to be, and with no
/// account yet it is the setup screen. There is no other login screen behind it.
fn can_log_in(cfg: &Config) -> bool {
    cfg.sessions != 0
}

/// The window service started before anybody is logged in: the lock screen is the login screen. Once somebody has logged in, `session` (the screen task's) waits for
/// the session's program manager and gives what the desktop needs (`[display, manager, power, control]`); the service then goes on as `run` with the same screen, the login screen going when the desktop's
/// wallpaper is there. Returns false at once, having started nothing, only where there is no session service (`can_log_in`). Otherwise it does not return.
pub fn login_then_run(mut cfg: Config, session: fn() -> [u64; 4], resumed: bool) -> bool {
    if !can_log_in(&cfg) {
        return false;
    }
    cfg.display = 0;
    cfg.manager = None;
    cfg.control = 0;
    // a locked data volume: its passphrase first. Nothing asks the session service before it is open: the service is a program, started only once the file system
    // serves (until then a call to it would wait)
    let state = volume_state(&cfg);
    let locked = state == Some(vol::LOCKED);
    let damaged = state == Some(vol::DAMAGED);
    let sessions = cfg.sessions;
    if locked || damaged {
        cfg.sessions = 0;
    }
    let mut os = Os::new(cfg);
    os.load_login_theme();
    os.logged_in = false;
    if damaged {
        // the volume does not read (it is never formatted over): nothing can be done from here, and it stays said
        os.lock = None;
        os.service.disconnect(LOCK_CLIENT);
        if os.service.connect(LOCK_CLIENT, false) {
            os.service.set_lockscreen(LOCK_CLIENT, true);
            match metallium_lock::Lock::start_notice(&mut InProc { os: &mut os }, now_ms(), "Storage damaged", "This phone's storage cannot be read.\nNothing on it was changed.") {
                Ok(l) => {
                    os.lock = Some(l);
                    paper(&mut os);
                }
                Err(e) => metallium_driver_rt::println!("[window-service] the notice did not start: {}", e.0),
            }
        }
        metallium_driver_rt::println!("[window-service] the data volume is damaged: said so; nobody can log in");
        loop {
            let busy = os.step();
            os.pause(busy);
        }
    }
    if locked {
        os.volume = os.cfg.store;
        os.lock = None;
        os.service.disconnect(LOCK_CLIENT);
        if os.service.connect(LOCK_CLIENT, false) {
            os.service.set_lockscreen(LOCK_CLIENT, true);
            match metallium_lock::Lock::start_volume(&mut InProc { os: &mut os }, now_ms()) {
                Ok(l) => {
                    os.lock = Some(l);
                    paper(&mut os);
                }
                Err(e) => metallium_driver_rt::println!("[window-service] the storage's lock screen did not start: {}", e.0),
            }
        }
        metallium_driver_rt::println!("[window-service] the data volume is locked: its passphrase is asked for");
        while os.volume != 0 {
            let busy = os.step();
            os.pause(busy);
        }
        os.cfg.sessions = sessions;
    }
    // Development builds only: `METALLIUM_AUTOLOGIN=name:passphrase` logs that account in at once. The pair is in the image: never set it for one that is given to anyone.
    // Only for the boot's first login: the other ttys' login screens are for other users (Switch user).
    let nobody = !matches!(call(os.cfg.sessions, [SS_ACTIVE, 0, 0]), (0, r) if r[0] & 0xFF == 0);
    if let Some((name, pass)) = option_env!("METALLIUM_AUTOLOGIN").and_then(|s| s.split_once(':')).filter(|_| nobody) {
        if session_login(os.cfg.sessions, name.as_bytes(), pass.as_bytes()) == SS_OK {
            metallium_driver_rt::println!("[window-service] automatic login as {name} (METALLIUM_AUTOLOGIN)");
            os.logged_in = true;
        }
    }
    // Built again under a session that has the screen (the kernel restarted the screen task: a crash, or a debugging build pushed a new window service): the passphrase is not asked
    // for again (the session service would say the user is logged in already); the screen task hands the session over below, as after a login.
    if resumed && !nobody && !os.logged_in {
        // (the lock screen `Os::new` made stays, and locks: the window service that was here may have been locked, and a crash must not open the session to whoever holds the phone)
        os.logged_in = true;
        if let Some(mut l) = os.lock.take() {
            l.lock_now(&mut InProc { os: &mut os }, now_ms());
            os.lock = Some(l);
        }
        metallium_driver_rt::println!("[window-service] resumed under the session that has the screen");
    }
    // the login screen, unless that logged in already
    if !os.logged_in {
        // (the lock screen `Os::new` started goes: the login screen takes its place, as the same client)
        os.lock = None;
        os.service.disconnect(LOCK_CLIENT);
        if os.service.connect(LOCK_CLIENT, false) {
            os.service.set_lockscreen(LOCK_CLIENT, true);
            // (no account yet: the setup screen, which makes the first and logs it in)
            let setup = accounts(os.cfg.sessions) == 0;
            let started = if setup { metallium_lock::Lock::start_setup(&mut InProc { os: &mut os }, now_ms()) } else { metallium_lock::Lock::start_login(&mut InProc { os: &mut os }, now_ms()) };
            match started {
                Ok(l) => {
                    os.lock = Some(l);
                    paper(&mut os);
                }
                Err(e) => metallium_driver_rt::println!("[window-service] the login screen did not start: {}", e.0),
            }
            metallium_driver_rt::println!("[window-service] the {} screen is up", if setup { "setup" } else { "login" });
        }
    }
    loop {
        let busy = os.step();
        if os.logged_in && os.cfg.display == 0 {
            // somebody logged in: the screen task waits for the session's manager and hands over the display endpoint
            let [display, manager, power, control] = session();
            let s = Session { display, manager: manager as u32, power, control };
            os.cfg.display = s.display;
            os.cfg.manager = (s.manager != 0).then_some(s.manager);
            os.cfg.power = (s.power != 0).then_some(s.power);
            os.cfg.control = s.control;
            metallium_driver_rt::println!("[window-service] the session's desktop starts: display endpoint {}, program manager task {}", s.display, s.manager);
        }
        if os.logged_in && os.service.has_wallpaper() && os.lock.as_ref().is_some_and(|l| l.logged_in()) {
            if let Some(mut l) = os.lock.take() {
                l.desktop_ready(&mut InProc { os: &mut os });
                os.lock = Some(l);
            }
        }
        os.pause(busy);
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
