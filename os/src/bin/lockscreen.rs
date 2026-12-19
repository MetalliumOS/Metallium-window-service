//! lockscreen: the lock screen (`role = lockscreen`). A window above everything that takes all input while it is shown: the time, a passphrase field and an on-screen keyboard, in glass over a blur of whatever is behind.
//! It starts unlocked (the greeter has just asked for the passphrase) with the lock window empty; the power key, or the system UI's Lock tile, locks it. The lock is the
//! window service's, not this program's: started again while the session is locked (a crash, an update), it is told so and locks at once, and its window cannot be put
//! away until the passphrase has been accepted. The passphrase is checked by the compositor against the session
//! service (`LOCK_VERIFY`): this program never holds anything that could open the user's files, only what the user typed, and clears it as soon as it is sent.
//! The keyboard is the system's (`metallium_window::keyboard`), drawn in this window rather than shown by SystemUI: the passphrase never passes through another program.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::*;
use metallium_window::os::Windows;
use metallium_window::keyboard::{self as kbd, Key, Layer};
use metallium_window::proto::{Event, Kind, Phase};
use metallium_window::ui::{keymap, Theme};
use metallium_window::{Verdict, Window};

#[derive(Default)]
struct LockScreen;

const KEY_POWER: u32 = 116;


struct Lock {
    win: Windows,
    w: Window,
    size: (i32, i32),
    locked: bool,
    text: Vec<u8>,
    theme: Theme,
    layer: Layer,
    pressed: Option<usize>,
    /// What the screen says under the field, and until when (ticks) the next try is held off.
    note: String,
    wait_until: u64,
    dirty: bool,
}

fn clock() -> (i64, i64) {
    let s = (ticks() / 100) as i64;
    ((s / 3600) % 24, (s / 60) % 60)
}

impl Lock {
    fn portrait(&self) -> bool {
        self.size.1 > self.size.0
    }

    /// Where the keyboard is: the screen's width at the bottom (three fifths of it, centred, on a wide screen), a little above the edge.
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

    fn draw(&mut self) {
        let (w, h) = self.size;
        let mut l = CommandList::new();
        let (hh, mm) = clock();
        let cx = w / 2;
        let portrait = self.portrait();
        let ty = if portrait { h / 9 } else { h / 12 };
        // the time, large, and a line under it
        let time = alloc::format!("{hh:02}:{mm:02}");
        let _ = l.text(cx - 133, ty, 9, 0xFFFFFF, 255, &time);
        let _ = l.label(cx - 62, ty + 9 * 9 + 24, FaceId::Large, 0xFFFFFF, 200, "Locked");
        // the field: a glass pill with a bright edge, and a dot for each character
        let fw = if portrait { w * 8 / 10 } else { w / 2 };
        let fh = if portrait { 120 } else { 80 };
        let fy = if portrait { h * 36 / 100 } else { ty + 9 * 9 + 90 };
        let field = Rect::new(cx - fw / 2, fy, fw, fh);
        let _ = l.fill_round(field.inflate(2), fh / 2 + 2, 0xFFFFFF, 90);
        let _ = l.fill_round(field, fh / 2, 0x101828, 120);
        let n = self.text.len().min(22) as i32;
        let step = 44;
        let x0 = cx - (n * step) / 2 + step / 2;
        for i in 0..n {
            let d = Rect::new(x0 + i * step - 13, fy + fh / 2 - 13, 26, 26);
            let _ = l.fill_round(d, 13, 0xFFFFFF, 255);
        }
        if self.text.is_empty() {
            let _ = l.label(cx - 150, fy + fh / 2 - 18, FaceId::Large, 0xFFFFFF, 120, "Passphrase");
        }
        if !self.note.is_empty() {
            let _ = l.label(cx - self.note.len() as i32 * 10, fy + fh + 30, FaceId::Large, 0xFF9A90, 255, &self.note);
        }
        // the keys: the system's keyboard
        let keys = self.keys();
        let pressed: Vec<usize> = self.pressed.into_iter().collect();
        kbd::draw_into(&mut l, &self.theme, self.layer, &keys, &pressed);
        let _ = self.win.draw(self.w, &l, false);
        self.dirty = false;
    }

    fn lock(&mut self) {
        if self.locked {
            return;
        }
        self.locked = true;
        self.clear_input();
        self.note.clear();
        self.layer = Layer::default();
        let (w, h) = self.size;
        // (the look may have changed since the last time: the user's theme)
        self.theme = self.win.theme().unwrap_or(self.theme);
        let mut g = self.theme.glass(0);
        g.blur = g.blur.max(36);
        g.tint_alpha = g.tint_alpha.max(150);
        let _ = self.win.set_glass(self.w, 0, (0, 0, w, h), g);
        // the keyboard on its own glass, as SystemUI's is
        let k = self.kb_rect();
        let pad = (k.w / 90).max(4);
        let _ = self.win.set_glass(self.w, 1, (k.x - pad, k.y - pad, k.w + 2 * pad, k.h + 2 * pad), self.theme.glass(self.theme.card_radius as i32));
        self.draw();
        let _ = self.win.set_rect(self.w, 0, 0, w as u32, h as u32);
    }

    fn unlock(&mut self) {
        self.locked = false;
        self.clear_input();
        let _ = self.win.set_rect(self.w, 0, 0, 0, 0);
        let _ = self.win.clear_glass(self.w, 0);
        let _ = self.win.clear_glass(self.w, 1);
        let _ = self.win.draw(self.w, &CommandList::new(), false);
    }

    fn clear_input(&mut self) {
        self.text.iter_mut().for_each(|b| *b = 0);
        self.text.clear();
    }

    fn submit(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let now = ticks();
        if now < self.wait_until {
            self.note = alloc::format!("Try again in {} s", (self.wait_until - now) / 100 + 1);
            self.dirty = true;
            return;
        }
        self.note = String::from("Checking...");
        self.draw();
        match self.win.lock_verify(self.w, &self.text) {
            Ok(()) => self.unlock(),
            Err(Verdict::Wrong(wait_ms)) => {
                self.clear_input();
                self.wait_until = ticks() + wait_ms / 10;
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
        if self.text.len() < 120 {
            self.text.push(c);
        }
    }

    fn key(&mut self, k: Key) {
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
            Key::Enter => return self.submit(),
            Key::Shift | Key::Symbols(_) | Key::More(_) => {}
        }
        // (a capital is for one letter, as on a phone; the page keys change the layer)
        self.layer = kbd::press(self.layer, k).1;
        self.dirty = true;
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Key { code, down: true, .. } if code == KEY_POWER && !self.locked => self.lock(),
            // (the session is locked and this lock screen has just started: it was started again while locked, after a crash or an update. The window service
            // kept the lock and shows nothing but the wallpaper until the lock is back)
            Event::Configure { state, .. } if state & 8 != 0 && !self.locked => {
                println!("[lockscreen] the session is locked: locking again");
                self.lock();
            }
            Event::Key { code, down: true, mods, .. } if self.locked => match code {
                keymap::ENTER => self.submit(),
                keymap::BACKSPACE => self.key(Key::Backspace),
                c => {
                    if let Some(ch) = keymap::char_of(c, mods).filter(|ch| ch.is_ascii() && !ch.is_ascii_control()) {
                        self.note.clear();
                        self.push(ch as u8);
                        self.dirty = true;
                    }
                }
            },
            Event::Pointer { phase, x, y, .. } if self.locked => {
                let keys = self.keys();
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
                        if let (Some(i), Some(j)) = (was, hit) {
                            if i == j {
                                self.key(keys[i].1);
                                return;
                            }
                        }
                        self.dirty = true;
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


fn setup() -> Option<Lock> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let w = win.create(Kind::Lock, (sw, sh), None).ok()?;
    let win_theme = win.theme().unwrap_or_default();
    let _ = win.set_title(w, "Lock screen");
    Some(Lock { win, w, size: (sw as i32, sh as i32), locked: false, text: Vec::new(), theme: win_theme, layer: Layer::default(), pressed: None, note: String::new(), wait_until: 0, dirty: false })
}

impl UIAbility for LockScreen {
    fn on_create(&mut self, ctx: &AppContext) {
        ctx.spawn(async move {
            let mut ui = loop {
                match setup() {
                    Some(x) => break x,
                    None => async_rt::sleep(30).await,
                }
            };
            println!("[lockscreen] up on the window service");
            let mut n = 0u32;
            loop {
                if let Ok(e) = timeout(if ui.locked { 5 } else { 50 }, ui.win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = ui.win.poll_event() {
                        ui.event(e);
                    }
                }
                n += 1;
                // (the time moves on; and a wait that has run out is not shown any more)
                if ui.locked && n % 100 == 0 {
                    if !ui.note.is_empty() && ticks() >= ui.wait_until && ui.note.starts_with("Wrong passphrase. Wait") {
                        ui.note.clear();
                    }
                    ui.dirty = true;
                }
                if ui.locked && ui.dirty {
                    ui.draw();
                }
            }
        });
    }
}

metallium_app!(LockScreen);
