//! The system's lock screen, drawn by the window service itself (`metallium-lock`).
//!
//! It is not a program: the window service runs it as a client of its own, inside its own task, through the same window protocol a program uses (a
//! [`Transport`] that calls the service directly). It is the only holder of the lock-screen role, so no program can show the lock window or pretend to be the lock.
//! The lock itself is the window service's (it stays until the session service accepted a passphrase, `LOCK_VERIFY`); this draws it and takes the passphrase.
//!
//! What it shows while locked: the time, a passphrase field and the system keyboard (`metallium_window::keyboard`, drawn in the lock window: what is typed never passes
//! through another program), on glass over a blur of whatever is behind. Unlocked, the lock window has no size. The power key (or the shell's `LOCK`) locks.
//!
//! No system calls: the caller gives it the time (`now`, milliseconds since boot) and steps it ([`Lock::step`]); `tests.rs` runs it against the window service's core.
#![no_std]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};
use metallium_window::keyboard::{self as kbd, Key, Layer};
use metallium_window::proto::{Event, Kind, Phase};
use metallium_window::ui::{keymap, Ink, Theme};
use metallium_window::{Connection, Error, Transport, Verdict, Window};

#[cfg(test)]
mod tests;

/// The power key (Linux key code): it locks.
pub const KEY_POWER: u32 = 116;

/// The longest passphrase taken.
const MAX: usize = 120;

pub struct Lock {
    conn: Connection,
    w: Window,
    size: (i32, i32),
    locked: bool,
    /// What was typed (cleared to zeros before it is dropped).
    text: Vec<u8>,
    theme: Theme,
    layer: Layer,
    pressed: Option<usize>,
    /// What the screen says under the field, and until when (ms) the next try is held off.
    note: String,
    wait_until: u64,
    dirty: bool,
    /// The minute last drawn (the time moves on).
    minute: u64,
}

impl Lock {
    /// Connect to the service and make the lock window (no size: unlocked). The caller has made this client the lock screen.
    pub fn start(t: &mut dyn Transport) -> Result<Lock, Error> {
        let mut conn = Connection::connect(t)?;
        let (sw, sh) = conn.screen();
        let w = conn.create(t, Kind::Lock, (sw, sh), None)?;
        let _ = conn.set_title(t, w, "Lock screen");
        let theme = conn.theme(t).unwrap_or_default();
        Ok(Lock {
            conn,
            w,
            size: (sw as i32, sh as i32),
            locked: false,
            text: Vec::new(),
            theme,
            layer: Layer::default(),
            pressed: None,
            note: String::new(),
            wait_until: 0,
            dirty: false,
            minute: u64::MAX,
        })
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Take what the service sent and draw what changed.
    pub fn step(&mut self, t: &mut dyn Transport, now: u64) {
        while let Some(e) = self.conn.next_event(t) {
            self.event(t, e, now);
        }
        if !self.locked {
            return;
        }
        // (the time moves on; a wait that has run out is not shown any more)
        if now / 60_000 != self.minute {
            self.dirty = true;
        }
        if self.note.starts_with("Wrong passphrase. Wait") && now >= self.wait_until {
            self.note.clear();
            self.dirty = true;
        }
        if self.dirty {
            self.draw(t, now);
        }
    }

    /// Where the keyboard is: as wide as it is on this screen (`keyboard::width_on`), centred, a little above the bottom edge.
    fn kb_rect(&self) -> Rect {
        let (w, h) = self.size;
        let kw = kbd::width_on(w, h);
        let kh = kbd::keys_height(kw);
        Rect::new((w - kw) / 2, h - kh - (h / 40).max(24), kw, kh)
    }

    /// The keys of the layer that shows, in screen coordinates.
    fn keys(&self) -> Vec<(Rect, Key)> {
        let k = self.kb_rect();
        kbd::keys(self.layer, k.w).into_iter().map(|(r, key)| (Rect::new(r.x + k.x, r.y + k.y, r.w, r.h), key)).collect()
    }

    fn draw(&mut self, t: &mut dyn Transport, now: u64) {
        let (w, h) = self.size;
        let th = self.theme;
        let mut l = CommandList::new();
        self.minute = now / 60_000;
        let s = now / 1000;
        let (hh, mm) = ((s / 3600) % 24, (s / 60) % 60);
        let cx = w / 2;
        let portrait = h > w;
        let ty = if portrait { h / 9 } else { h / 12 };
        // the time, large, and a line under it
        let time = alloc::format!("{hh:02}:{mm:02}");
        let _ = l.text(cx - 133, ty, 9, th.ink, Ink::Primary.alpha(&th), &time);
        let _ = l.label(cx - 62, ty + 9 * 9 + 24, FaceId::Large, th.ink, Ink::Secondary.alpha(&th), "Locked");
        // the field: a control-coloured pill, a dot for each character
        let fw = if portrait { w * 8 / 10 } else { w / 2 };
        let fh = if portrait { 120 } else { 80 };
        let k = self.kb_rect();
        let fy = (if portrait { h * 36 / 100 } else { ty + 9 * 9 + 90 }).min(k.y - fh - 90);
        let field = Rect::new(cx - fw / 2, fy, fw, fh);
        let _ = l.fill_round(field, fh / 2, th.control, 255);
        let n = self.text.len().min(22) as i32;
        let step = 44;
        let x0 = cx - (n * step) / 2 + step / 2;
        for i in 0..n {
            let d = Rect::new(x0 + i * step - 13, fy + fh / 2 - 13, 26, 26);
            let _ = l.fill_round(d, 13, th.ink, Ink::Primary.alpha(&th));
        }
        if self.text.is_empty() {
            let _ = l.label(cx - 150, fy + fh / 2 - 18, FaceId::Large, th.ink, Ink::Dim.alpha(&th), "Passphrase");
        }
        if !self.note.is_empty() {
            let _ = l.label(cx - self.note.len() as i32 * 10, fy + fh + 30, FaceId::Large, 0xFF9A90, 255, &self.note);
        }
        // the keys: the system's keyboard
        let keys = self.keys();
        let pressed: Vec<usize> = self.pressed.into_iter().collect();
        kbd::draw_into(&mut l, &th, self.layer, &keys, &pressed);
        let _ = self.conn.draw(t, self.w, &l, false);
        self.dirty = false;
    }

    fn lock(&mut self, t: &mut dyn Transport, now: u64) {
        if self.locked {
            return;
        }
        self.locked = true;
        self.clear_input();
        self.note.clear();
        self.layer = Layer::default();
        let (w, h) = self.size;
        // (the look may have changed since the last time: the user's theme)
        self.theme = self.conn.theme(t).unwrap_or(self.theme);
        let mut g = self.theme.glass(0);
        g.blur = g.blur.max(36);
        g.tint_alpha = g.tint_alpha.max(150);
        let _ = self.conn.set_glass(t, self.w, 0, (0, 0, w, h), g);
        // the keyboard on its own glass, as SystemUI's is
        let k = self.kb_rect();
        let pad = (k.w / 90).max(4);
        let _ = self.conn.set_glass(t, self.w, 1, (k.x - pad, k.y - pad, k.w + 2 * pad, k.h + 2 * pad), self.theme.glass(self.theme.card_radius as i32));
        self.draw(t, now);
        let _ = self.conn.set_rect(t, self.w, 0, 0, w as u32, h as u32);
    }

    fn unlock(&mut self, t: &mut dyn Transport) {
        self.locked = false;
        self.clear_input();
        self.pressed = None;
        let _ = self.conn.set_rect(t, self.w, 0, 0, 0, 0);
        let _ = self.conn.clear_glass(t, self.w, 0);
        let _ = self.conn.clear_glass(t, self.w, 1);
        let _ = self.conn.draw(t, self.w, &CommandList::new(), false);
    }

    fn clear_input(&mut self) {
        self.text.iter_mut().for_each(|b| *b = 0);
        self.text.clear();
    }

    fn submit(&mut self, t: &mut dyn Transport, now: u64) {
        if self.text.is_empty() {
            return;
        }
        if now < self.wait_until {
            self.note = alloc::format!("Try again in {} s", (self.wait_until - now) / 1000 + 1);
            self.dirty = true;
            return;
        }
        self.note = String::from("Checking...");
        self.draw(t, now);
        let verdict = self.conn.lock_verify(t, self.w, &self.text);
        self.clear_input();
        match verdict {
            Ok(()) => self.unlock(t),
            Err(Verdict::Wrong(wait_ms)) => {
                self.wait_until = now + wait_ms;
                self.note = if wait_ms > 0 { alloc::format!("Wrong passphrase. Wait {} s", wait_ms / 1000 + 1) } else { String::from("Wrong passphrase") };
                self.dirty = true;
            }
            Err(Verdict::Failed) => {
                self.note = String::from("Cannot check the passphrase");
                self.dirty = true;
            }
        }
    }

    fn push(&mut self, c: u8) {
        if self.text.len() < MAX {
            self.text.push(c);
        }
    }

    fn key(&mut self, t: &mut dyn Transport, k: Key, now: u64) {
        self.note.clear();
        match k {
            Key::Char(c) => {
                let c = if self.layer.shift && !self.layer.symbols { c.to_ascii_uppercase() } else { c };
                if c.is_ascii() {
                    self.push(c as u8);
                }
            }
            Key::Space => self.push(b' '),
            Key::Backspace => {
                if let Some(b) = self.text.last_mut() {
                    *b = 0;
                }
                self.text.pop();
            }
            Key::Enter => return self.submit(t, now),
            Key::Shift | Key::Symbols(_) | Key::More(_) => {}
        }
        // (a capital is for one letter, as on a phone; the page keys change the layer)
        self.layer = kbd::press(self.layer, k).1;
        self.dirty = true;
    }

    fn event(&mut self, t: &mut dyn Transport, e: Event, now: u64) {
        match e {
            Event::Key { code, down: true, .. } if code == KEY_POWER && !self.locked => self.lock(t, now),
            // (the session is locked but this lock is not: the window service kept the lock while the lock screen was gone, and tells it so)
            Event::Configure { state, .. } if state & 8 != 0 && !self.locked => self.lock(t, now),
            Event::Key { code, down: true, mods, .. } if self.locked => match code {
                keymap::ENTER => self.submit(t, now),
                keymap::BACKSPACE => self.key(t, Key::Backspace, now),
                c => {
                    if let Some(ch) = keymap::char_of(c, mods).filter(|ch| ch.is_ascii() && !ch.is_ascii_control()) {
                        self.note.clear();
                        self.push(ch as u8);
                        self.dirty = true;
                    }
                }
            },
            Event::Pointer { phase, x, y, .. } if self.locked => {
                let k = self.kb_rect();
                let hit = kbd::key_at(&kbd::keys(self.layer, k.w), x - k.x, y - k.y);
                match phase {
                    Phase::Down | Phase::Move => {
                        if self.pressed != hit {
                            self.pressed = hit;
                            self.dirty = true;
                        }
                    }
                    Phase::Up => {
                        let was = self.pressed.take();
                        self.dirty = true;
                        if let (Some(i), Some(j)) = (was, hit) {
                            if i == j {
                                let key = self.keys()[i].1;
                                self.key(t, key, now);
                            }
                        }
                    }
                    Phase::Cancel => {
                        self.pressed = None;
                        self.dirty = true;
                    }
                    Phase::Hover => {}
                }
            }
            _ => {}
        }
    }
}
