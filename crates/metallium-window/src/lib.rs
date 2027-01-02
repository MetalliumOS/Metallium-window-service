//! The program side of the Metallium-OS window protocol.
//!
//! ```text
//! let mut c = Connection::connect(&mut transport)?;
//! let win = c.create(&mut transport, Kind::App, (0, 0), None)?;     // the service decides the size; a CONFIGURE event tells it
//! c.draw(&mut transport, win, &list, true)?;                        // a metallium-draw command list
//! c.set_glass(&mut transport, win, 0, (40, 80, 300, 120), GlassSpec::default())?;
//! while let Some(event) = c.next_event(&mut transport) { /* Configure, Pointer, Key, Focus, Close, FrameDone */ }
//! c.wait(&mut transport, 100);                                      // until the next event, at most 100 ticks
//! ```
//!
//! The system is behind [`Transport`]: `IPC_CALL` on the window service's endpoint and shared memory on Metallium-OS (the `os` feature), the service itself in a test.
//! For applications built on the SDK, the `os` feature also gives `ctx.window()` ([`os::WindowContext`]): an async event stream that wakes the application's executor.
#![no_std]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use metallium_draw::{wire, CommandList};
pub use metallium_window_proto as proto;
use metallium_window_proto::*;

#[cfg(feature = "os")]
pub mod os;
pub mod anim;
pub mod appicon;
pub mod bars;
pub mod clock;
pub mod dialog;
pub mod dropdown;
mod clockfont;
pub mod gesture;
pub mod keyboard;
pub mod lang;
pub mod paint;
pub mod photo;
pub mod pick;
pub mod suggest;
mod pieces;
pub mod scroll;
pub mod ui;

/// What a program needs from its system.
pub trait Transport {
    /// One request on the service's endpoint: the answer's three words (a failed call is a negative status in the first).
    fn call(&mut self, w: [u64; 3]) -> [u64; 3];
    /// The session page the service named in HELLO.
    fn page(&mut self, slot: u64) -> Option<&mut [u32]>;
    /// Sleep until `word` of the page is no longer `value` or `ticks` pass (0 = no limit).
    fn wait(&mut self, slot: u64, word: usize, value: u32, ticks: u64);
}

/// A refused request: the service's status.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Error(pub i64);

impl Error {
    pub fn is_permission(&self) -> bool {
        self.0 == E_PERM as i64
    }
}

fn check(r: [u64; 3]) -> Result<[u64; 3], Error> {
    if r[0] == 0 {
        Ok(r)
    } else {
        Err(Error(r[0] as i64))
    }
}

/// An account, as `op::USERS` gives it (for Settings' list of users).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    pub name: String,
    pub admin: bool,
    /// Logged in now (on some tty).
    pub logged_in: bool,
    /// The user whose session asked.
    pub you: bool,
    /// A child's account: it adds and deletes no accounts.
    pub child: bool,
}

impl User {
    /// The first account made: the phone's administrator for good, which cannot be deleted.
    pub fn first(&self) -> bool {
        self.uid == 1
    }

    /// The name to show: the first account is "Administrator", whatever its account name is.
    pub fn shown_name(&self) -> String {
        if self.first() {
            return String::from("Administrator");
        }
        // (account names are lower case; a name reads with a capital)
        let mut c = self.name.chars();
        c.next().map_or_else(String::new, |f| f.to_ascii_uppercase().to_string() + c.as_str())
    }
}

/// What the lock screen's passphrase check said when it did not say yes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Not the user's passphrase; the next try may only come after this many milliseconds (0: now).
    Wrong(u64),
    /// The check could not be done.
    Failed,
    /// (`LOGIN`) That user is logged in already, on another screen: Switch user goes there.
    LoggedIn,
}

/// A window of this program (the number the service knows it by).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Window(pub u8);

pub struct Connection {
    page: u64,
    screen: (u32, u32),
    sizes: [(u32, u32, u32); MAX_WINDOWS],
    used: [bool; MAX_WINDOWS],
}

impl Connection {
    pub fn connect(t: &mut dyn Transport) -> Result<Connection, Error> {
        let r = check(t.call([word0(op::HELLO, 0, VERSION as u64), 0, 0]))?;
        Ok(Connection { page: r[1], screen: split_size(r[2]), sizes: [(0, 0, 0); MAX_WINDOWS], used: [false; MAX_WINDOWS] })
    }

    /// The screen's size when the connection was made.
    pub fn screen(&self) -> (u32, u32) {
        self.screen
    }

    /// Make a window of `kind`. `size` is what it would like (0, 0: whatever the service decides; apps get the screen); the real size comes in a CONFIGURE event, and
    /// [`size`](Self::size) has it once that event was read.
    pub fn create(&mut self, t: &mut dyn Transport, kind: Kind, size: (u32, u32), parent: Option<Window>) -> Result<Window, Error> {
        let num = self.used.iter().position(|u| !u).ok_or(Error(E_NOSPC as i64))? as u8;
        check(t.call([word0(op::CREATE, num, kind as u64), size_word(size.0, size.1), parent.map_or(0, |p| p.0 as u64 + 1)]))?;
        self.used[num as usize] = true;
        Ok(Window(num))
    }

    pub fn destroy(&mut self, t: &mut dyn Transport, w: Window) {
        let _ = t.call([word0(op::DESTROY, w.0, 0), 0, 0]);
        if let Some(u) = self.used.get_mut(w.0 as usize) {
            *u = false;
        }
    }

    pub fn set_title(&mut self, t: &mut dyn Transport, w: Window, title: &str) -> Result<(), Error> {
        let b = title.as_bytes();
        if b.len() > MAX_TITLE {
            return Err(Error(E_INVAL as i64));
        }
        t.page(self.page).map(|p| ring::scratch_write(p, b));
        check(t.call([word0(op::SET_TITLE, w.0, b.len() as u64), 0, 0])).map(|_| ())
    }

    /// [`set_layer_rect`](Self::set_layer_rect) for several windows in one request (`SET_LAYERS`), so that they move in the same frame and the program waits for the service once.
    /// A service that does not know the request gets one for each.
    pub fn set_layer_rects(&mut self, t: &mut dyn Transport, moves: &[(Window, (i32, i32, u32, u32))]) -> Result<(), Error> {
        for chunk in moves.chunks(op::MAX_LAYER_MOVES) {
            let mut bytes = Vec::with_capacity(chunk.len() * 16);
            for &(w, rect) in chunk {
                for word in [w.0 as u32, rect.0 as u32, rect.1 as u32, size_word(rect.2, rect.3) as u32] {
                    bytes.extend_from_slice(&word.to_le_bytes());
                }
            }
            t.page(self.page).map(|p| ring::scratch_write(p, &bytes));
            if chunk.len() == 1 || check(t.call([word0(op::SET_LAYERS, chunk[0].0 .0, chunk.len() as u64), 0, 0])).is_err() {
                for &(w, rect) in chunk {
                    self.set_layer_rect(t, w, rect)?;
                }
            }
        }
        Ok(())
    }

    /// Keep the screen's picture as it is (`on`) until released, for a change made of several requests; the app in front only (`op::HOLD`).
    pub fn hold(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(), Error> {
        check(t.call([word0(op::HOLD, w.0, on as u64), 0, 0])).map(|_| ())
    }

    /// Where a popup or overlay wants to be.
    pub fn set_rect(&mut self, t: &mut dyn Transport, w: Window, x: i32, y: i32, width: u32, height: u32) -> Result<(), Error> {
        check(t.call([word0(op::SET_RECT, w.0, 0), pos_word(x, y), size_word(width, height)])).map(|_| ())
    }

    /// Show a command list in the window (in the window's own coordinates). With `frame`, a FRAME_DONE event comes when it has been shown.
    pub fn draw(&mut self, t: &mut dyn Transport, w: Window, list: &CommandList, frame: bool) -> Result<(), Error> {
        let bytes = wire::encode(list).map_err(|_| Error(E_INVAL as i64))?;
        if bytes.len() > MAX_LIST_BYTES {
            return Err(Error(E_INVAL as i64));
        }
        let flags = if frame { COMMIT_FRAME } else { 0 };
        if bytes.len() <= session::SCRATCH_BYTES {
            t.page(self.page).map(|p| ring::scratch_write(p, &bytes));
            return check(t.call([word0(op::LIST_ONE, w.0, (bytes.len() as u64) << 8 | flags), 0, 0])).map(|_| ());
        }
        check(t.call([word0(op::LIST_BEGIN, w.0, bytes.len() as u64), 0, 0]))?;
        for chunk in bytes.chunks(session::SCRATCH_BYTES) {
            t.page(self.page).map(|p| ring::scratch_write(p, chunk));
            check(t.call([word0(op::LIST_CHUNK, w.0, chunk.len() as u64), 0, 0]))?;
        }
        check(t.call([word0(op::LIST_COMMIT, w.0, flags), 0, 0])).map(|_| ())
    }

    /// Give the window an image (`0x00RRGGBB` pixels, `w` x `h`) that its command lists can name as `ImageId(id)`. Big images take many requests: do it once, at the start.
    pub fn upload_image(&mut self, t: &mut dyn Transport, win: Window, id: u32, w: i32, h: i32, pixels: &[u32]) -> Result<(), Error> {
        if w <= 0 || h <= 0 || pixels.len() != (w as usize) * (h as usize) {
            return Err(Error(E_INVAL as i64));
        }
        check(t.call([word0(op::IMAGE_BEGIN, win.0, id as u64), w as u64, h as u64]))?;
        let per = session::SCRATCH_BYTES / 4;
        let mut bytes = Vec::with_capacity(session::SCRATCH_BYTES);
        for chunk in pixels.chunks(per) {
            bytes.clear();
            for p in chunk {
                bytes.extend_from_slice(&p.to_le_bytes());
            }
            t.page(self.page).map(|p| ring::scratch_write(p, &bytes));
            check(t.call([word0(op::IMAGE_CHUNK, win.0, bytes.len() as u64), 0, 0]))?;
        }
        check(t.call([word0(op::IMAGE_COMMIT, win.0, 0), 0, 0])).map(|_| ())
    }

    /// As `upload_image`, from raw 24-bit RGB bytes (`r, g, b` per pixel): no list of pixels is built, a chunk at a time is converted.
    pub fn upload_image_rgb(&mut self, t: &mut dyn Transport, win: Window, id: u32, w: i32, h: i32, rgb: &[u8]) -> Result<(), Error> {
        if w <= 0 || h <= 0 || rgb.len() != (w as usize) * (h as usize) * 3 {
            return Err(Error(E_INVAL as i64));
        }
        check(t.call([word0(op::IMAGE_BEGIN, win.0, id as u64), w as u64, h as u64]))?;
        let per = session::SCRATCH_BYTES / 4;
        let mut bytes = Vec::with_capacity(session::SCRATCH_BYTES);
        for chunk in rgb.chunks(per * 3) {
            bytes.clear();
            for p in chunk.chunks_exact(3) {
                bytes.extend_from_slice(&((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).to_le_bytes());
            }
            t.page(self.page).map(|p| ring::scratch_write(p, &bytes));
            check(t.call([word0(op::IMAGE_CHUNK, win.0, bytes.len() as u64), 0, 0]))?;
        }
        check(t.call([word0(op::IMAGE_COMMIT, win.0, 0), 0, 0])).map(|_| ())
    }

    pub fn drop_image(&mut self, t: &mut dyn Transport, win: Window, id: u32) -> Result<(), Error> {
        check(t.call([word0(op::IMAGE_DROP, win.0, id as u64), 0, 0])).map(|_| ())
    }

    /// Mark a rectangle of the window (`x, y, w, h` in its own coordinates) as glass number `index` (`0..MAX_GLASS`): the service blurs and bends what is behind it.
    /// The window's own list is drawn over the glass, so it normally leaves that area empty or translucent, and draws the pane's content there.
    pub fn set_glass(&mut self, t: &mut dyn Transport, w: Window, index: usize, rect: (i32, i32, i32, i32), spec: GlassSpec) -> Result<(), Error> {
        let (extra, w2) = spec.pack();
        check(t.call([word0(op::SET_GLASS, w.0, index as u64 & 0xFF | 1 << 8 | extra << 16), pack_rect(rect.0, rect.1, rect.2, rect.3), w2])).map(|_| ())
    }

    pub fn clear_glass(&mut self, t: &mut dyn Transport, w: Window, index: usize) -> Result<(), Error> {
        check(t.call([word0(op::SET_GLASS, w.0, index as u64 & 0xFF), 0, 0])).map(|_| ())
    }

    /// Give glass pane `index` a soft shadow (`None`: none); see `op::SET_SHADOW`.
    pub fn set_shadow(&mut self, t: &mut dyn Transport, w: Window, index: usize, shadow: Option<ShadowSpec>) -> Result<(), Error> {
        let on = shadow.is_some() as u64;
        check(t.call([word0(op::SET_SHADOW, w.0, index as u64 & 0xFF | on << 8), shadow.map_or(0, |s| s.pack()), 0])).map(|_| ())
    }

    /// Have the compositor keep this window's finished picture (see `op::SET_LAYER`): glass is set over the rectangle it will fill, the window is drawn once, and then its size alone says how much of it shows.
    pub fn set_layer(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(), Error> {
        check(t.call([word0(op::SET_LAYER, w.0, on as u64), 0, 0])).map(|_| ())
    }

    /// [`set_layer`](Self::set_layer) with the rectangle of the screen the kept picture covers named (the window's rectangle is then the part of it that shows).
    pub fn set_layer_rect(&mut self, t: &mut dyn Transport, w: Window, rect: (i32, i32, u32, u32)) -> Result<(), Error> {
        self.set_layer_rect_round(t, w, rect, 0)
    }

    /// [`set_layer_rect`](Self::set_layer_rect) with the bottom corners of the part that shows rounded by `radius` (pixels, up to 255) while it ends above the screen's bottom.
    pub fn set_layer_rect_round(&mut self, t: &mut dyn Transport, w: Window, rect: (i32, i32, u32, u32), radius: u8) -> Result<(), Error> {
        check(t.call([word0(op::SET_LAYER, w.0, 1 | (radius as u64) << 8), pos_word(rect.0, rect.1), size_word(rect.2, rect.3)])).map(|_| ())
    }

    /// A kept picture that *slides*: `rect` is where the picture is made, the window's rectangle is where it is shown (the picture's top left at the window's top left, cut at the screen's edge),
    /// and `radius` rounds the corners of the window's rectangle (see `op::SET_LAYER`).
    pub fn set_layer_slide(&mut self, t: &mut dyn Transport, w: Window, rect: (i32, i32, u32, u32), radius: u8) -> Result<(), Error> {
        check(t.call([word0(op::SET_LAYER, w.0, 1 | (radius as u64) << 8 | 1 << 16), pos_word(rect.0, rect.1), size_word(rect.2, rect.3)])).map(|_| ())
    }

    /// Make the `Home` window `w` page `slot` of the launcher's pager, its home rectangle `rect` (see `op::SET_PAGE`).
    pub fn set_page(&mut self, t: &mut dyn Transport, w: Window, slot: u8, rect: (i32, i32, u32, u32)) -> Result<(), Error> {
        check(t.call([word0(op::SET_PAGE, w.0, slot as u64 | 1 << 8), pos_word(rect.0, rect.1), size_word(rect.2, rect.3)])).map(|_| ())
    }

    /// The next picture drawn of app window `w` moves in (see `op::TRANSITION`; `way`: a `TRANSITION_*`).
    pub fn transition(&mut self, t: &mut dyn Transport, w: Window, way: u64) -> Result<(), Error> {
        check(t.call([word0(op::TRANSITION, w.0, way), 0, 0])).map(|_| ())
    }

    /// The tile at `rect` of the screen leaves `delay` ms after the first: the launcher starts an app (see `op::LEAVE_TILE`).
    pub fn leave_tile(&mut self, t: &mut dyn Transport, w: Window, rect: (i32, i32, u32, u32), delay: u64) -> Result<(), Error> {
        check(t.call([word0(op::LEAVE_TILE, w.0, delay), pos_word(rect.0, rect.1), size_word(rect.2, rect.3)])).map(|_| ())
    }

    /// Fade window `w`: 0 not at all, 255 gone (see `op::SET_FADE`).
    pub fn set_fade(&mut self, t: &mut dyn Transport, w: Window, fade: u8) -> Result<(), Error> {
        check(t.call([word0(op::SET_FADE, w.0, fade as u64), 0, 0])).map(|_| ())
    }

    /// Show window `w` fitted into `rect` of the screen (`None`: unscaled again; see `op::SET_SCALE`).
    pub fn set_scale(&mut self, t: &mut dyn Transport, w: Window, rect: Option<(i32, i32, u32, u32)>) -> Result<(), Error> {
        let r = rect.unwrap_or((0, 0, 0, 0));
        check(t.call([word0(op::SET_SCALE, w.0, rect.is_some() as u64), pos_word(r.0, r.1), size_word(r.2, r.3)])).map(|_| ())
    }

    /// Make the window `w` an ordinary window again, no page of the pager.
    pub fn clear_page(&mut self, t: &mut dyn Transport, w: Window) -> Result<(), Error> {
        check(t.call([word0(op::SET_PAGE, w.0, 0), 0, 0])).map(|_| ())
    }

    /// Slide the page: `Some(dx)` shows its picture `dx` pixels right of its home rectangle, `None` makes it an ordinary window again.
    pub fn shift_page(&mut self, t: &mut dyn Transport, w: Window, dx: Option<i32>) -> Result<(), Error> {
        check(t.call([word0(op::SHIFT_PAGE, w.0, dx.is_some() as u64), dx.unwrap_or(0) as u32 as u64, 0])).map(|_| ())
    }

    /// Back (shell clients only: the gesture bar): the app in front is asked to close its window (`op::BACK`).
    pub fn back(&mut self, t: &mut dyn Transport) -> Result<(), Error> {
        check(t.call([word0(op::BACK, 0, 0), 0, 0])).map(|_| ())
    }

    /// A surface for app window `w`, `size` pixels (see `op::SURFACE`): the slot its shared memory is in.
    pub fn surface(&mut self, t: &mut dyn Transport, w: Window, size: (u32, u32)) -> Result<u64, Error> {
        check(t.call([word0(op::SURFACE, w.0, 1), size_word(size.0, size.1), 0])).map(|r| r[1])
    }

    /// Have the window service copy the screen into memory shared with this client, through window `w` (see `op::CAPTURE`; shell clients only) or stop doing so: the slot
    /// of the memory and the size of one picture in it.
    pub fn capture(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(u64, (u32, u32)), Error> {
        check(t.call([word0(op::CAPTURE, w.0, on as u64), 0, 0])).map(|r| (r[1], split_size(r[2])))
    }

    /// App window `w`'s surface goes.
    pub fn surface_off(&mut self, t: &mut dyn Transport, w: Window) -> Result<(), Error> {
        check(t.call([word0(op::SURFACE, w.0, 0), 0, 0])).map(|_| ())
    }

    /// Show the surface's pixels as they are now, scaled into `dest` (x, y, w, h in the window; w or h 0: the pixels' size); `frame`: a FRAME_DONE once shown.
    pub fn surface_show(&mut self, t: &mut dyn Transport, w: Window, dest: (i32, i32, u32, u32), frame: bool) -> Result<(), Error> {
        check(t.call([word0(op::SURFACE_SHOW, w.0, frame as u64), pos_word(dest.0, dest.1), size_word(dest.2, dest.3)])).map(|_| ())
    }

    /// App window `w` wants the whole screen, or not any more: the shell's bars hide while it is in front (see `op::SET_FULLSCREEN`).
    /// A short buzz of the vibration motor (haptic feedback): `ms` up to `MAX_VIBRATE_MS`, `pct` strength (see `op::VIBRATE`).
    pub fn vibrate(&mut self, t: &mut dyn Transport, ms: u32, pct: u8) -> Result<(), Error> {
        check(t.call([word0(op::VIBRATE, 0, 0), ms as u64, pct as u64])).map(|_| ())
    }

    pub fn fullscreen(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(), Error> {
        check(t.call([word0(op::SET_FULLSCREEN, w.0, on as u64), 0, 0])).map(|_| ())
    }

    /// `w` has a text field being typed in (or not any more): the shell shows the keyboard (see `op::INPUT`).
    pub fn input(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(), Error> {
        self.input_as(t, w, on, Default::default(), 0)
    }

    /// [`input`](Self::input) saying which keyboard suits it, and how often a finger has put the cursor somewhere (`serial`).
    pub fn input_as(&mut self, t: &mut dyn Transport, w: Window, on: bool, kind: crate::proto::InputKind, serial: u16) -> Result<(), Error> {
        let arg = on as u64 | (kind as u64) << 8 | (serial as u64) << 16;
        check(t.call([word0(op::INPUT, w.0, arg), 0, 0])).map(|_| ())
    }

    /// The on-screen keyboard's key for the window typed into (shell clients only; see `op::TYPE`).
    pub fn type_key(&mut self, t: &mut dyn Transport, code: u32, down: bool, mods: u32) -> Result<(), Error> {
        check(t.call([word0(op::TYPE, 0, 0), code as u64, down as u64 | (mods as u64) << 8])).map(|_| ())
    }

    /// A gesture window of the shell's that shows over the home screen too, or only while an app is in front (see `op::GESTURE_HOME`).
    pub fn gesture_home(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(), Error> {
        check(t.call([word0(op::GESTURE_HOME, w.0, on as u64), 0, 0])).map(|_| ())
    }

    /// This app window's page, from row `top` down, shows `by` rows lower (see `op::PULL`).
    pub fn pull(&mut self, t: &mut dyn Transport, w: Window, top: u32, by: u32) -> Result<(), Error> {
        check(t.call([word0(op::PULL, w.0, (top & 0xFFFF) as u64 | (by as u64 & 0xFFFF) << 16), 0, 0])).map(|_| ())
    }

    /// The wallpaper under this window (see `op::MAGIC_UNDER`).
    pub fn magic_under(&mut self, t: &mut dyn Transport, w: Window, on: bool) -> Result<(), Error> {
        check(t.call([word0(op::MAGIC_UNDER, w.0, on as u64), 0, 0])).map(|_| ())
    }

    /// The system's look (see `op::THEME`).
    pub fn theme(&mut self, t: &mut dyn Transport) -> Result<Theme, Error> {
        let a = check(t.call([word0(op::THEME, 0, 0), 0, 0]))?;
        let b = check(t.call([word0(op::THEME, 0, 1), 0, 0]))?;
        Ok(Theme::unpack([a[1], a[2], b[1], b[2]]))
    }

    /// A new look for the whole system (shell clients only; see `op::SET_THEME`).
    pub fn set_theme(&mut self, t: &mut dyn Transport, theme: &Theme) -> Result<(), Error> {
        let w = theme.pack();
        check(t.call([word0(op::SET_THEME, 0, 0), w[0], w[1]]))?;
        check(t.call([word0(op::SET_THEME, 0, 1), w[2], w[3]])).map(|_| ())
    }

    /// Recents (shell clients only; see `op::SHOW_APP`): show the app window of the program with task `task` fitted into `card` (corners of `radius`, its text faded by
    /// `fade`: 0 not at all, 255 gone), or (`None`) take its card away; `task` 0 and `None` take every card away.
    pub fn show_app(&mut self, t: &mut dyn Transport, task: u32, card: Option<(i32, i32, u32, u32)>, radius: u8, fade: u8) -> Result<(), Error> {
        let r = card.unwrap_or((0, 0, 0, 0));
        let arg = card.is_some() as u64 | (radius as u64) << 8 | ((task & 0xFF_FFFF) as u64) << 16;
        check(t.call([word0(op::SHOW_APP, 0, arg), pos_word(r.0, r.1), size_word(r.2, r.3) | (fade as u64) << 32])).map(|_| ())
    }

    /// What the shell's bars take at the top and bottom of the screen while an app is in front (shell clients only; see `op::SET_INSETS`).
    pub fn set_insets(&mut self, t: &mut dyn Transport, top: u32, bottom: u32) -> Result<(), Error> {
        check(t.call([word0(op::SET_INSETS, 0, 0), size_word(top, bottom), 0])).map(|_| ())
    }

    /// Say whether Wi-Fi is connected, for the lock screen's status bar (the shell only, see `op::NET_STATUS`).
    pub fn set_online(&mut self, t: &mut dyn Transport, online: bool) -> Result<(), Error> {
        check(t.call([word0(op::NET_STATUS, 0, 0), online as u64, 0])).map(|_| ())
    }

    /// The battery and the charger (`None`: the machine has none).
    pub fn battery(&mut self, t: &mut dyn Transport) -> Result<Option<metallium_window_proto::Battery>, Error> {
        check(t.call([word0(op::BATTERY, 0, 0), 0, 0])).map(|r| metallium_window_proto::Battery::from_words(r[1], r[2]))
    }

    /// How the app in front stands (`op::APP_SHOWN`, the shell only): 0 until it has drawn, then a number that changes with each picture.
    pub fn app_shown(&mut self, t: &mut dyn Transport) -> Result<u64, Error> {
        check(t.call([word0(op::APP_SHOWN, 0, 0), 0, 0])).map(|r| r[1])
    }

    /// The machine's "USB control" switch: set it (`Some`) and/or read it (`None` back: the machine has none; the Settings app only, see `op::USB_CONTROL`).
    pub fn usb_control(&mut self, t: &mut dyn Transport, set: Option<bool>) -> Result<Option<bool>, Error> {
        let arg = set.map_or(2, |on| on as u64);
        check(t.call([word0(op::USB_CONTROL, 0, arg), 0, 0])).map(|r| (r[1] != op::USB_NONE as u64).then_some(r[1] == 1))
    }

    /// Access to the user's files from a computer on the cable: set it (`Some`) and/or read it (`None` back: the machine has no such thing; the Settings app only).
    pub fn usb_files(&mut self, t: &mut dyn Transport, set: Option<bool>) -> Result<Option<bool>, Error> {
        let arg = set.map_or(5, |on| 3 + on as u64);
        check(t.call([word0(op::USB_CONTROL, 0, arg), 0, 0])).map(|r| (r[1] != op::USB_NONE as u64).then_some(r[1] == 1))
    }

    /// Whether the system log is kept in files: set it (`Some`) and/or read it (`None` back: the machine has no such thing; the Settings app only).
    pub fn keep_logs(&mut self, t: &mut dyn Transport, set: Option<bool>) -> Result<Option<bool>, Error> {
        let arg = set.map_or(11, |on| 9 + on as u64);
        check(t.call([word0(op::USB_CONTROL, 0, arg), 0, 0])).map(|r| (r[1] != op::USB_NONE as u64).then_some(r[1] == 1))
    }

    /// The machine's time zone (`clock::ZONES`' number); with `set`, a new one (the Settings app only, see `op::TIME_ZONE`).
    pub fn time_zone(&mut self, t: &mut dyn Transport, set: Option<u16>) -> Result<u16, Error> {
        let (arg, z) = set.map_or((0, 0), |z| (1, z));
        let r = check(t.call([word0(op::TIME_ZONE, 0, arg), z as u64, 0]))?;
        Ok(set.unwrap_or(r[1] as u16))
    }

    /// Whether the time comes from the network; with `set`, switched (the Settings app only, see `op::TIME_SET`).
    pub fn time_auto(&mut self, t: &mut dyn Transport, set: Option<bool>) -> Result<bool, Error> {
        let (arg, v) = set.map_or((0, 0), |on| (1, on as u64));
        let r = check(t.call([word0(op::TIME_SET, 0, arg), v, 0]))?;
        Ok(set.unwrap_or(r[1] == 1))
    }

    /// Set the time by hand (seconds since 1970, UTC), while it does not come from the network (the Settings app only, see `op::TIME_SET`).
    pub fn set_time(&mut self, t: &mut dyn Transport, utc: u64) -> Result<(), Error> {
        check(t.call([word0(op::TIME_SET, 0, 2), utc, 0])).map(|_| ())
    }

    /// Restart the machine into its boot loader (the Settings app only, see `op::USB_CONTROL`). The machine goes a few seconds later and stays there until a
    /// computer on the cable brings it back.
    pub fn boot_loader(&mut self, t: &mut dyn Transport) -> Result<(), Error> {
        check(t.call([word0(op::USB_CONTROL, 0, 6), 0, 0])).map(|_| ())
    }

    /// Restart the machine (the Settings app only, see `op::USB_CONTROL`).
    pub fn restart(&mut self, t: &mut dyn Transport) -> Result<(), Error> {
        check(t.call([word0(op::USB_CONTROL, 0, 7), 0, 0])).map(|_| ())
    }

    /// Switch the machine off (the Settings app only, see `op::USB_CONTROL`).
    pub fn shut_down(&mut self, t: &mut dyn Transport) -> Result<(), Error> {
        check(t.call([word0(op::USB_CONTROL, 0, 8), 0, 0])).map(|_| ())
    }

    /// The screen's brightness in percent: set it (`Some`) and/or read it (see `op::BRIGHTNESS`; shell clients only).
    pub fn brightness(&mut self, t: &mut dyn Transport, set: Option<u8>) -> Result<u8, Error> {
        let arg = set.map_or(0, |p| p.min(100) as u64 | 1 << 8);
        check(t.call([word0(op::BRIGHTNESS, 0, arg), 0, 0])).map(|r| r[1] as u8)
    }

    /// How long the screen stays on untouched, in seconds (0: for ever): set it (`Some`) and/or read it (see `op::SCREEN_TIMEOUT`).
    pub fn screen_timeout(&mut self, t: &mut dyn Transport, set: Option<u16>) -> Result<u16, Error> {
        let arg = set.map_or(0, |s| 1 << 15 | (s & 0x7FFF) as u64);
        check(t.call([word0(op::SCREEN_TIMEOUT, 0, arg), 0, 0])).map(|r| r[1] as u16)
    }

    /// The Settings app's brightness: `done` false while a finger is still on its slider (the shell is told only of the value it ends at; see `op::BRIGHTNESS`).
    pub fn set_brightness(&mut self, t: &mut dyn Transport, p: u8, done: bool) -> Result<u8, Error> {
        let arg = p.min(100) as u64 | 1 << 8 | (!done as u64) << 9;
        check(t.call([word0(op::BRIGHTNESS, 0, arg), 0, 0])).map(|r| r[1] as u8)
    }

    /// Ask the lock screen to lock now (shell clients only; `w` is any window of the caller).
    pub fn lock(&mut self, t: &mut dyn Transport, w: Window) -> Result<(), Error> {
        check(t.call([word0(op::LOCK, w.0, 0), 0, 0])).map(|_| ())
    }

    /// The lock screen asks whether `passphrase` is the logged-in user's. `Ok(())`: it is. `Err(Verdict::Wrong(wait_ms))`: it is not (and the next try is held off for `wait_ms`, 0 for none);
    /// `Err(Verdict::Failed)`: it could not be checked (not the lock screen, no session service). The bytes are cleared from the shared page afterwards.
    pub fn lock_verify(&mut self, t: &mut dyn Transport, w: Window, passphrase: &[u8]) -> Result<(), Verdict> {
        if passphrase.is_empty() || passphrase.len() > 128 {
            return Err(Verdict::Failed);
        }
        t.page(self.page).map(|p| ring::scratch_write(p, passphrase));
        let r = t.call([word0(op::LOCK_VERIFY, w.0, passphrase.len() as u64), 0, 0]);
        t.page(self.page).map(|p| ring::scratch_write(p, &[0u8; 128][..passphrase.len()]));
        match r[0] {
            0 => Ok(()),
            x if x == metallium_window_proto::E_LOGIN => Err(Verdict::Wrong(r[1])),
            _ => Err(Verdict::Failed),
        }
    }

    /// The lock screen's "Delete account" screen: `passphrase` is what the user typed there to agree (`op::REMOVE_CONFIRM`). `Ok(())`: the account is deleted and
    /// the machine restarts; the errors are [`lock_verify`](Self::lock_verify)'s. The bytes are cleared from the shared page afterwards.
    pub fn remove_confirm(&mut self, t: &mut dyn Transport, w: Window, passphrase: &[u8]) -> Result<(), Verdict> {
        if passphrase.is_empty() || passphrase.len() > 128 {
            return Err(Verdict::Failed);
        }
        t.page(self.page).map(|p| ring::scratch_write(p, passphrase));
        let r = t.call([word0(op::REMOVE_CONFIRM, w.0, passphrase.len() as u64), 0, 0]);
        t.page(self.page).map(|p| ring::scratch_write(p, &[0u8; 128][..passphrase.len()]));
        match r[0] {
            0 => Ok(()),
            x if x == metallium_window_proto::E_LOGIN => Err(Verdict::Wrong(r[1])),
            _ => Err(Verdict::Failed),
        }
    }

    /// The Settings app asks to delete the user's account (`op::REMOVE_USER`): the window service's own screen takes it from there.
    pub fn remove_user(&mut self, t: &mut dyn Transport, uid: u8) -> Result<(), Error> {
        check(t.call([word0(op::REMOVE_USER, 0, uid as u64), 0, 0])).map(|_| ())
    }

    /// End the session and go to the sign-in screen (the Settings app; see `op::SIGN_OUT`).
    pub fn sign_out(&mut self, t: &mut dyn Transport) -> Result<(), Error> {
        check(t.call([word0(op::SIGN_OUT, 0, 0), 0, 0])).map(|_| ())
    }

    /// The lock screen logs `name` in with `passphrase` (`op::LOGIN`): `Ok(())` logged in, `Err(Verdict::Wrong(wait_ms))` not, `Err(Verdict::LoggedIn)` that user has a session
    /// already (`E_EXIST`), `Err(Verdict::Failed)` it could not be done.
    /// The bytes are cleared from the shared page afterwards.
    pub fn login(&mut self, t: &mut dyn Transport, w: Window, name: &[u8], passphrase: &[u8]) -> Result<(), Verdict> {
        if name.is_empty() || name.len() > 16 || passphrase.is_empty() || passphrase.len() > 128 {
            return Err(Verdict::Failed);
        }
        let mut both = [0u8; 144];
        both[..name.len()].copy_from_slice(name);
        both[name.len()..name.len() + passphrase.len()].copy_from_slice(passphrase);
        let n = name.len() + passphrase.len();
        t.page(self.page).map(|p| ring::scratch_write(p, &both[..n]));
        both.iter_mut().for_each(|b| *b = 0);
        let r = t.call([word0(op::LOGIN, w.0, name.len() as u64 | (passphrase.len() as u64) << 8), 0, 0]);
        t.page(self.page).map(|p| ring::scratch_write(p, &[0u8; 144][..n]));
        match r[0] {
            0 => Ok(()),
            x if x == metallium_window_proto::E_LOGIN => Err(Verdict::Wrong(r[1])),
            x if x == metallium_window_proto::E_EXIST => Err(Verdict::LoggedIn),
            _ => Err(Verdict::Failed),
        }
    }

    /// The account at `index` (see `op::USERS`; shell clients and the Settings app): `Ok(None)` past the last.
    pub fn user(&mut self, t: &mut dyn Transport, index: u8) -> Result<Option<User>, Error> {
        let r = t.call([word0(op::USERS, 0, index as u64), 0, 0]);
        if r[0] == metallium_window_proto::E_NOENT {
            return Ok(None);
        }
        // (the first word carries the uid and the flags over a status of 0 in its low byte: not `check`'s plain 0)
        if r[0] & 0xFF != 0 {
            return Err(Error(r[0] as i64));
        }
        let mut raw = [0u8; 16];
        raw[..8].copy_from_slice(&r[1].to_le_bytes());
        raw[8..].copy_from_slice(&r[2].to_le_bytes());
        let n = raw.iter().position(|&b| b == 0).unwrap_or(16);
        let flags = r[0] >> 16;
        Ok(Some(User { uid: (r[0] >> 8 & 0xFF) as u32, name: String::from_utf8_lossy(&raw[..n]).into_owned(), admin: flags & 1 != 0, logged_in: flags & 2 != 0, you: flags & 4 != 0, child: flags & 8 != 0 }))
    }

    /// What a child's account may do (`op::CHILD`, the Settings app of an administrator): `what` as `proto::child`, the reply's first word without its status.
    pub fn child(&mut self, t: &mut dyn Transport, what: u8, uid: u32, a: u64, b: u64) -> Result<[u64; 3], Error> {
        let r = t.call([word0(op::CHILD, 0, what as u64 | (uid as u64 & 0xFFFF) << 8), a, b]);
        if r[0] & 0xFF != 0 {
            return Err(Error(r[0] as i64));
        }
        Ok(r)
    }

    /// The Wi-Fi driver's pages for the Settings app (see `op::WIFI`): the slots of its status page and its command page.
    pub fn wifi(&mut self, t: &mut dyn Transport) -> Result<(u64, u64), Error> {
        check(t.call([word0(op::WIFI, 0, 0), 0, 0])).map(|r| (r[1], r[2]))
    }

    /// Ask the window service to show its Add user form (shell clients and the Settings app; `w` is any window of the caller).
    pub fn add_user(&mut self, t: &mut dyn Transport, w: Window) -> Result<(), Error> {
        check(t.call([word0(op::ADD_USER, w.0, 0), 0, 0])).map(|_| ())
    }

    /// The lock screen's Add user form makes an account (`op::CREATE_USER`): `Ok(recovery key)`, or the error the service answered (`E_EXIST` the name is taken,
    /// `E_PERM` not allowed, `E_INVAL` a name that is not allowed). The bytes are cleared from the shared page afterwards.
    pub fn create_user(&mut self, t: &mut dyn Transport, w: Window, name: &[u8], passphrase: &[u8]) -> Result<[u8; 16], u64> {
        if name.is_empty() || name.len() > 16 || passphrase.is_empty() || passphrase.len() > 128 {
            return Err(metallium_window_proto::E_INVAL);
        }
        let mut both = [0u8; 144];
        both[..name.len()].copy_from_slice(name);
        both[name.len()..name.len() + passphrase.len()].copy_from_slice(passphrase);
        let n = name.len() + passphrase.len();
        t.page(self.page).map(|p| ring::scratch_write(p, &both[..n]));
        both.iter_mut().for_each(|b| *b = 0);
        let r = t.call([word0(op::CREATE_USER, w.0, name.len() as u64 | (passphrase.len() as u64) << 8), 0, 0]);
        t.page(self.page).map(|p| ring::scratch_write(p, &[0u8; 144][..n]));
        if r[0] != 0 {
            return Err(r[0]);
        }
        let mut key = [0u8; 16];
        key[..8].copy_from_slice(&r[1].to_le_bytes());
        key[8..].copy_from_slice(&r[2].to_le_bytes());
        Ok(key)
    }

    /// Ask for the window to be in front and have the keys.
    pub fn focus(&mut self, t: &mut dyn Transport, w: Window) -> Result<(), Error> {
        check(t.call([word0(op::FOCUS, w.0, 0), 0, 0])).map(|_| ())
    }

    /// The oldest event not read yet. A CONFIGURE updates [`size`](Self::size) before it is returned.
    pub fn next_event(&mut self, t: &mut dyn Transport) -> Option<Event> {
        let e = ring::pop(t.page(self.page)?)?;
        if let Event::Configure { window, w, h, state } = e {
            if let Some(s) = self.sizes.get_mut(window as usize) {
                *s = (w, h, state);
            }
        }
        Some(e)
    }

    /// Every event waiting, oldest first.
    pub fn events(&mut self, t: &mut dyn Transport) -> Vec<Event> {
        let mut v = Vec::new();
        while let Some(e) = self.next_event(t) {
            v.push(e);
        }
        v
    }

    /// The size to draw the window for, and whether it is shown (what the last CONFIGURE said).
    pub fn size(&self, w: Window) -> (u32, u32) {
        self.sizes.get(w.0 as usize).map_or((0, 0), |s| (s.0, s.1))
    }

    pub fn is_shown(&self, w: Window) -> bool {
        self.sizes.get(w.0 as usize).is_some_and(|s| s.2 & 1 != 0)
    }

    /// The shell's bars over an app window (top, bottom), as its last CONFIGURE said.
    pub fn insets(&self, w: Window) -> (u32, u32) {
        self.sizes.get(w.0 as usize).map_or((0, 0), |s| metallium_window_proto::app_insets(s.2))
    }

    /// Whether app window `w` shows only as a card in recents, as its last CONFIGURE said.
    pub fn is_in_card(&self, w: Window) -> bool {
        self.sizes.get(w.0 as usize).is_some_and(|s| s.2 & 4 != 0)
    }

    pub fn is_focused(&self, w: Window) -> bool {
        self.sizes.get(w.0 as usize).is_some_and(|s| s.2 & 2 != 0)
    }

    /// Sleep until an event arrives (or `ticks` pass; 0 = no limit). Returns at once if one is already waiting.
    pub fn wait(&mut self, t: &mut dyn Transport, ticks: u64) {
        let Some(p) = t.page(self.page) else { return };
        let (seq, read) = (p[session::SEQ], p[session::READ]);
        if seq != read {
            return;
        }
        t.wait(self.page, session::SEQ, seq, ticks);
    }

    /// How many events were lost because the ring was full (pointer motion first).
    pub fn dropped(&self, t: &mut dyn Transport) -> u32 {
        t.page(self.page).map_or(0, |p| p[session::DROPPED])
    }

    pub fn bye(self, t: &mut dyn Transport) {
        let _ = t.call([word0(op::BYE, 0, 0), 0, 0]);
    }

    /// The slot or handle of the session page (the `os` module maps it).
    pub fn page_slot(&self) -> u64 {
        self.page
    }
}

#[cfg(test)]
mod tests;
