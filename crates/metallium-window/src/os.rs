//! Metallium-OS: the window service's endpoint and session page through system calls, and `ctx.window()` for applications.
//!
//! A program with `permission = display` has the service's endpoint in slot 2. HELLO answers with the slot the session page is in; the page is mapped when first used.
#![allow(unsafe_code)]
use crate::{Connection, Error, Transport, Window};
use alloc::vec::Vec;
use metallium_draw::CommandList;
use metallium_programs::app::AppContext;
use metallium_programs::async_rt::wait_until;
use metallium_programs::sync::Mutex;
use metallium_window_proto::{session, Event, GlassSpec, Kind, ShadowSpec, Theme};

/// An application's main window: draw, touch, keys and back, with the window and its loop taken care of.
#[path = "appwin.rs"]
pub mod app;

/// The service's endpoint in a program with `permission = display`.
pub const SERVICE_SLOT: u64 = 2;
const WAIT_WORD: u64 = 32;

/// System calls as the connection's transport.
pub struct OsTransport {
    service: u64,
    /// The mapped pages: capability slot and the address the kernel put the page at.
    maps: Vec<(u64, usize)>,
}

impl OsTransport {
    pub fn new(service_slot: u64) -> OsTransport {
        OsTransport { service: service_slot, maps: Vec::new() }
    }
}

impl Default for OsTransport {
    fn default() -> Self {
        OsTransport::new(SERVICE_SLOT)
    }
}

impl Transport for OsTransport {
    fn call(&mut self, w: [u64; 3]) -> [u64; 3] {
        match metallium_programs::call(self.service, w) {
            (st, _) if st < 0 => [st as u64, 0, 0],
            (_, r) => r,
        }
    }

    fn page(&mut self, slot: u64) -> Option<&mut [u32]> {
        if !self.maps.iter().any(|m| m.0 == slot) {
            let addr = metallium_programs::map_anywhere(slot, true);
            if addr <= 0 {
                return None;
            }
            self.maps.push((slot, addr as usize));
        }
        let addr = self.maps.iter().find(|m| m.0 == slot)?.1;
        // SAFETY: the kernel mapped one writable page (`session::PAGE_WORDS` words, page aligned) at `addr` for this capability, and it stays mapped as long as the transport lives
        // (nothing unmaps it). The service writes the same memory, so only whole words are read or written, and the slice is borrowed from `self`, so no second one exists.
        Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u32, session::PAGE_WORDS) })
    }

    fn wait(&mut self, slot: u64, word: usize, value: u32, ticks: u64) {
        if let Some(&(_, addr)) = self.maps.iter().find(|m| m.0 == slot) {
            metallium_programs::svc(WAIT_WORD, (addr + word * 4) as u64, value as u64, ticks, 0, 0);
        }
    }
}

struct State {
    conn: Connection,
    t: OsTransport,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// An app window's surface ([`Windows::surface`]): write its [`pixels`](Surface::pixels) (`0x00RRGGBB`, row after row), then [`show`](Surface::show) them. `show` copies
/// them at once, so the next picture can be written as soon as it returns.
pub struct Surface {
    windows: Windows,
    win: Window,
    size: (u32, u32),
    addr: usize,
}

impl Surface {
    /// Its size in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    /// Its pixels, to write.
    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the kernel mapped the surface's memory (at least `w * h` words, page aligned) writable at `addr` for this program, and it stays mapped while the window
        // service keeps the surface (a surface it took away faults, which only a program that keeps writing after `surface_off` would see). The window service only reads
        // it, during `show`; the slice is borrowed from `self`, so no second one exists.
        unsafe { core::slice::from_raw_parts_mut(self.addr as *mut u32, (self.size.0 * self.size.1) as usize) }
    }
    /// Show the pixels as they are now, scaled into `dest` (x, y, width, height in the window; under what the window's list draws there, which should leave it
    /// see-through). `frame`: a FRAME_DONE comes once it is on the screen.
    pub fn show(&self, dest: (i32, i32, u32, u32), frame: bool) -> Result<(), Error> {
        self.windows.with(|c, t| c.surface_show(t, self.win, dest, frame))
    }
}

/// `ctx.window()`: the application's windows.
pub trait WindowContext {
    /// Connect to the window service (once; later calls give the same connection). `None`: the manifest does not say `permission = display`, or there is no service.
    fn window(&self) -> Option<Windows>;
}

impl WindowContext for AppContext {
    fn window(&self) -> Option<Windows> {
        connect()
    }
}

/// Connect to the window service (once; later calls give the same connection). `None` when it is not there (yet): a program that starts with the session may be up before the
/// service is, so try again a little later.
pub fn connect() -> Option<Windows> {
    let mut g = STATE.lock();
    if g.is_none() {
        let mut t = OsTransport::default();
        let conn = Connection::connect(&mut t).ok()?;
        *g = Some(State { conn, t });
    }
    Some(Windows(()))
}

/// A handle to the application's connection. Cheap to copy; every call takes the connection for the moment it needs.
#[derive(Clone, Copy)]
pub struct Windows(());

impl Windows {
    fn with<R>(&self, f: impl FnOnce(&mut Connection, &mut OsTransport) -> R) -> R {
        let mut g = STATE.lock();
        let s = g.as_mut().expect("connected by ctx.window()");
        f(&mut s.conn, &mut s.t)
    }

    pub fn screen(&self) -> (u32, u32) {
        self.with(|c, _| c.screen())
    }
    pub fn create(&self, kind: Kind, size: (u32, u32), parent: Option<Window>) -> Result<Window, Error> {
        self.with(|c, t| c.create(t, kind, size, parent))
    }
    pub fn destroy(&self, w: Window) {
        self.with(|c, t| c.destroy(t, w))
    }
    pub fn set_title(&self, w: Window, title: &str) -> Result<(), Error> {
        self.with(|c, t| c.set_title(t, w, title))
    }
    pub fn set_rect(&self, w: Window, x: i32, y: i32, width: u32, height: u32) -> Result<(), Error> {
        self.with(|c, t| c.set_rect(t, w, x, y, width, height))
    }
    pub fn draw(&self, w: Window, list: &CommandList, frame: bool) -> Result<(), Error> {
        self.with(|c, t| c.draw(t, w, list, frame))
    }
    /// Give a window an image its lists can name (see [`Connection::upload_image`]); `pixels` are `0x00RRGGBB`.
    pub fn upload_image(&self, w: Window, id: u32, width: i32, height: i32, pixels: &[u32]) -> Result<(), Error> {
        self.with(|c, t| c.upload_image(t, w, id, width, height, pixels))
    }
    pub fn set_glass(&self, w: Window, index: usize, rect: (i32, i32, i32, i32), spec: GlassSpec) -> Result<(), Error> {
        self.with(|c, t| c.set_glass(t, w, index, rect, spec))
    }
    pub fn clear_glass(&self, w: Window, index: usize) -> Result<(), Error> {
        self.with(|c, t| c.clear_glass(t, w, index))
    }
    pub fn set_shadow(&self, w: Window, index: usize, shadow: Option<ShadowSpec>) -> Result<(), Error> {
        self.with(|c, t| c.set_shadow(t, w, index, shadow))
    }
    pub fn set_layer(&self, w: Window, on: bool) -> Result<(), Error> {
        self.with(|c, t| c.set_layer(t, w, on))
    }
    pub fn set_layer_rect_round(&self, w: Window, rect: (i32, i32, u32, u32), radius: u8) -> Result<(), Error> {
        self.with(|c, t| c.set_layer_rect_round(t, w, rect, radius))
    }
    pub fn set_layer_slide(&self, w: Window, rect: (i32, i32, u32, u32), radius: u8) -> Result<(), Error> {
        self.with(|c, t| c.set_layer_slide(t, w, rect, radius))
    }
    pub fn set_layer_rect(&self, w: Window, rect: (i32, i32, u32, u32)) -> Result<(), Error> {
        self.with(|c, t| c.set_layer_rect(t, w, rect))
    }
    pub fn set_layer_rects(&self, moves: &[(Window, (i32, i32, u32, u32))]) -> Result<(), Error> {
        self.with(|c, t| c.set_layer_rects(t, moves))
    }
    pub fn hold(&self, w: Window, on: bool) -> Result<(), Error> {
        self.with(|c, t| c.hold(t, w, on))
    }
    pub fn pull(&self, w: Window, top: u32, by: u32) -> Result<(), Error> {
        self.with(|c, t| c.pull(t, w, top, by))
    }
    pub fn magic_under(&self, w: Window, on: bool) -> Result<(), Error> {
        self.with(|c, t| c.magic_under(t, w, on))
    }
    pub fn set_page(&self, w: Window, slot: u8, rect: (i32, i32, u32, u32)) -> Result<(), Error> {
        self.with(|c, t| c.set_page(t, w, slot, rect))
    }
    pub fn set_fade(&self, w: Window, fade: u8) -> Result<(), Error> {
        self.with(|c, t| c.set_fade(t, w, fade))
    }
    pub fn set_scale(&self, w: Window, rect: Option<(i32, i32, u32, u32)>) -> Result<(), Error> {
        self.with(|c, t| c.set_scale(t, w, rect))
    }
    pub fn clear_page(&self, w: Window) -> Result<(), Error> {
        self.with(|c, t| c.clear_page(t, w))
    }
    pub fn shift_page(&self, w: Window, dx: Option<i32>) -> Result<(), Error> {
        self.with(|c, t| c.shift_page(t, w, dx))
    }
    pub fn battery(&self) -> Result<Option<metallium_window_proto::Battery>, Error> {
        self.with(|c, t| c.battery(t))
    }
    pub fn app_shown(&self) -> Result<u64, Error> {
        self.with(|c, t| c.app_shown(t))
    }
    pub fn remove_user(&self, uid: u8) -> Result<(), Error> {
        self.with(|c, t| c.remove_user(t, uid))
    }
    pub fn sign_out(&self) -> Result<(), Error> {
        self.with(|c, t| c.sign_out(t))
    }
    pub fn usb_files(&self, set: Option<bool>) -> Result<Option<bool>, Error> {
        self.with(|c, t| c.usb_files(t, set))
    }

    pub fn keep_logs(&self, set: Option<bool>) -> Result<Option<bool>, Error> {
        self.with(|c, t| c.keep_logs(t, set))
    }

    pub fn usb_control(&self, set: Option<bool>) -> Result<Option<bool>, Error> {
        self.with(|c, t| c.usb_control(t, set))
    }
    pub fn time_zone(&self, set: Option<u16>) -> Result<u16, Error> {
        self.with(|c, t| c.time_zone(t, set))
    }
    pub fn time_auto(&self, set: Option<bool>) -> Result<bool, Error> {
        self.with(|c, t| c.time_auto(t, set))
    }
    pub fn set_time(&self, utc: u64) -> Result<(), Error> {
        self.with(|c, t| c.set_time(t, utc))
    }
    pub fn boot_loader(&self) -> Result<(), Error> {
        self.with(|c, t| c.boot_loader(t))
    }

    /// Restart the machine (the Settings app only).
    pub fn restart(&self) -> Result<(), Error> {
        self.with(|c, t| c.restart(t))
    }

    /// Switch the machine off (the Settings app only).
    pub fn shut_down(&self) -> Result<(), Error> {
        self.with(|c, t| c.shut_down(t))
    }
    pub fn brightness(&self, set: Option<u8>) -> Result<u8, Error> {
        self.with(|c, t| c.brightness(t, set))
    }
    pub fn back(&self) -> Result<(), Error> {
        self.with(|c, t| c.back(t))
    }
    pub fn set_insets(&self, top: u32, bottom: u32) -> Result<(), Error> {
        self.with(|c, t| c.set_insets(t, top, bottom))
    }
    pub fn set_online(&self, online: bool) -> Result<(), Error> {
        self.with(|c, t| c.set_online(t, online))
    }
    pub fn lock(&self, w: Window) -> Result<(), Error> {
        self.with(|c, t| c.lock(t, w))
    }
    /// How long the screen stays on untouched (seconds; 0: for ever).
    pub fn screen_timeout(&self, set: Option<u16>) -> Result<u16, Error> {
        self.with(|c, t| c.screen_timeout(t, set))
    }

    /// The Settings app's brightness (`done` false while its finger is still on the slider).
    pub fn set_brightness(&self, p: u8, done: bool) -> Result<u8, Error> {
        self.with(|c, t| c.set_brightness(t, p, done))
    }
    pub fn add_user(&self, w: Window) -> Result<(), Error> {
        self.with(|c, t| c.add_user(t, w))
    }
    /// The Wi-Fi driver's status and command pages, for the Settings app: their slots (see `op::WIFI`).
    pub fn wifi(&self) -> Result<(u64, u64), Error> {
        self.with(|c, t| c.wifi(t))
    }
    /// What a child's account may do (see [`Connection::child`](crate::Connection::child)).
    pub fn child(&self, what: u8, uid: u32, a: u64, b: u64) -> Result<[u64; 3], Error> {
        self.with(|c, t| c.child(t, what, uid, a, b))
    }
    /// The accounts (shell clients and the Settings app), in the order they were made.
    pub fn users(&self) -> Result<alloc::vec::Vec<crate::User>, Error> {
        let mut v = alloc::vec::Vec::new();
        for i in 0..64u8 {
            match self.with(|c, t| c.user(t, i))? {
                Some(u) => v.push(u),
                None => break,
            }
        }
        Ok(v)
    }
    pub fn lock_verify(&self, w: Window, passphrase: &[u8]) -> Result<(), crate::Verdict> {
        self.with(|c, t| c.lock_verify(t, w, passphrase))
    }
    pub fn focus(&self, w: Window) -> Result<(), Error> {
        self.with(|c, t| c.focus(t, w))
    }
    pub fn size(&self, w: Window) -> (u32, u32) {
        self.with(|c, _| c.size(w))
    }
    pub fn is_shown(&self, w: Window) -> bool {
        self.with(|c, _| c.is_shown(w))
    }
    /// Whether app window `w` shows only as a card in recents.
    pub fn is_in_card(&self, w: Window) -> bool {
        self.with(|c, _| c.is_in_card(w))
    }
    /// A surface for app window `w`: `size` pixels the app writes straight into memory shared with the window service, shown with [`Surface::show`] without being
    /// drawn from a list (a camera's viewfinder, a video, a game). Asking again at another size gives a new one (the old one's memory goes).
    pub fn surface(&self, w: Window, size: (u32, u32)) -> Result<Surface, Error> {
        let slot = self.with(|c, t| c.surface(t, w, size))?;
        let addr = metallium_programs::map_anywhere(slot, true);
        if addr <= 0 {
            return Err(Error(addr));
        }
        Ok(Surface { windows: *self, win: w, size, addr: addr as usize })
    }
    /// Start copying the screen into shared memory (`op::CAPTURE`, shell clients only), through window `w`: the memory's address (words, see the op) and a picture's size.
    pub fn capture_on(&self, w: Window) -> Result<(usize, (u32, u32)), Error> {
        let (slot, size) = self.with(|c, t| c.capture(t, w, true))?;
        let addr = metallium_programs::map_anywhere(slot, true);
        if addr <= 0 {
            let _ = self.with(|c, t| c.capture(t, w, false));
            return Err(Error(addr));
        }
        Ok((addr as usize, size))
    }
    /// Stop the screen capture (the memory it was in is not to be read any more).
    pub fn capture_off(&self, w: Window) -> Result<(), Error> {
        self.with(|c, t| c.capture(t, w, false)).map(|_| ())
    }
    /// App window `w`'s surface goes.
    pub fn surface_off(&self, w: Window) -> Result<(), Error> {
        self.with(|c, t| c.surface_off(t, w))
    }
    /// App window `w` wants the whole screen, or not any more (the shell hides its bars while it is in front; a swipe in from an edge shows them a while).
    /// A short buzz of the vibration motor (haptic feedback: a key, a button).
    pub fn vibrate(&self, ms: u32, pct: u8) -> Result<(), Error> {
        self.with(|c, t| c.vibrate(t, ms, pct))
    }
    pub fn fullscreen(&self, w: Window, on: bool) -> Result<(), Error> {
        self.with(|c, t| c.fullscreen(t, w, on))
    }
    /// The next picture of app window `w` moves in (`op::TRANSITION`).
    pub fn leave_tile(&self, w: Window, rect: (i32, i32, u32, u32), delay: u64) -> Result<(), Error> {
        self.with(|c, t| c.leave_tile(t, w, rect, delay))
    }
    pub fn transition(&self, w: Window, way: u64) -> Result<(), Error> {
        self.with(|c, t| c.transition(t, w, way))
    }
    /// `w` has a text field being typed in, or not any more (the shell shows the keyboard while one is).
    pub fn input(&self, w: Window, on: bool) -> Result<(), Error> {
        self.with(|c, t| c.input(t, w, on))
    }
    /// [`input`](Self::input) saying which keyboard suits it (see [`Connection::input_as`]).
    pub fn input_as(&self, w: Window, on: bool, kind: crate::proto::InputKind, serial: u16) -> Result<(), Error> {
        self.with(|c, t| c.input_as(t, w, on, kind, serial))
    }
    /// The on-screen keyboard's key for the window typed into (shell only).
    pub fn type_key(&self, code: u32, down: bool, mods: u32) -> Result<(), Error> {
        self.with(|c, t| c.type_key(t, code, down, mods))
    }
    /// A gesture window that shows over the home screen too (shell only).
    pub fn gesture_home(&self, w: Window, on: bool) -> Result<(), Error> {
        self.with(|c, t| c.gesture_home(t, w, on))
    }
    /// The system's look (any client).
    pub fn theme(&self) -> Result<Theme, Error> {
        self.with(|c, t| c.theme(t))
    }
    /// A new look for the whole system (shell only).
    pub fn set_theme(&self, theme: &Theme) -> Result<(), Error> {
        self.with(|c, t| c.set_theme(t, theme))
    }
    /// Recents: show program `task`'s app window as a card (shell only; see [`Connection::show_app`]).
    pub fn show_app(&self, task: u32, card: Option<(i32, i32, u32, u32)>, radius: u8, fade: u8) -> Result<(), Error> {
        self.with(|c, t| c.show_app(t, task, card, radius, fade))
    }
    /// The shell's bars over an app window (top, bottom).
    pub fn insets(&self, w: Window) -> (u32, u32) {
        self.with(|c, _| c.insets(w))
    }
    /// The next event, if one is waiting.
    pub fn poll_event(&self) -> Option<Event> {
        self.with(|c, t| c.next_event(t))
    }
    /// The next event, waiting for it without blocking the application's other tasks (the executor looks again every tick; an application with nothing else to do sleeps in between).
    pub async fn next_event(&self) -> Event {
        let me = *self;
        wait_until(move || me.poll_event()).await
    }
}
