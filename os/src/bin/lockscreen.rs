//! lockscreen: the lock screen (`role = lockscreen`). A window above everything that takes all input while it is shown: the time, a passphrase field and an on-screen keyboard, in glass over a blur of whatever is behind.
//! It starts unlocked (the greeter has just asked for the passphrase) with the lock window empty; the power key, or the system UI's Lock tile, locks it. The passphrase is checked by the compositor against the session
//! service (`LOCK_VERIFY`): this program never holds anything that could open the user's files, only what the user typed, and clears it as soon as it is sent.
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
use metallium_window::proto::{Event, GlassSpec, Kind, Phase};
use metallium_window::{Verdict, Window};

#[derive(Default)]
struct LockScreen;

const KEY_POWER: u32 = 116;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Char(u8),
    Shift,
    Back,
    Page,
    Space,
    Enter,
}

struct Key {
    r: Rect,
    label: &'static str,
    ch: [u8; 1],
    act: Act,
}

const LETTERS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
const UPPER: [&str; 3] = ["QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"];
const SYMBOLS_A: [&str; 3] = ["1234567890", "-/:;()&@\"$", ".,?!'"];
const SYMBOLS_B: [&str; 3] = ["[]{}#%^*+=", "_\\|~<>`", ".,?!'"];

struct Lock {
    win: Windows,
    w: Window,
    size: (i32, i32),
    locked: bool,
    text: Vec<u8>,
    shift: bool,
    page: u8,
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

    /// The keys of the keyboard as they are now (page, shift), placed at the bottom of the screen.
    fn keys(&self) -> Vec<Key> {
        let (w, h) = self.size;
        let kw = if self.portrait() { w } else { w * 3 / 5 };
        let kx = (w - kw) / 2;
        let kh = if self.portrait() { h / 19 } else { h / 10 };
        let gap = kw / 80 + 4;
        let unit = (kw - 9 * gap - 2 * gap) / 10;
        let rows_y = h - 4 * (kh + gap) - if self.portrait() { h / 25 } else { 12 };
        let set: &[&str; 3] = match (self.page, self.shift) {
            (0, false) => &LETTERS,
            (0, true) => &UPPER,
            (_, false) => &SYMBOLS_A,
            (_, true) => &SYMBOLS_B,
        };
        let mut keys = Vec::new();
        let width = |halves: i32| halves * (unit + gap) / 2 - gap;
        for (ri, row) in set.iter().enumerate() {
            let mut cells: Vec<(Act, i32, &'static str, u8)> = Vec::new();
            if ri == 2 {
                cells.push((Act::Shift, 3, if self.page == 0 { "Shift" } else { "#+=" }, 0));
            }
            for b in row.bytes() {
                cells.push((Act::Char(b), 2, "", b));
            }
            if ri == 2 {
                cells.push((Act::Back, 3, "Del", 0));
            }
            let total: i32 = cells.iter().map(|c| width(c.1)).sum::<i32>() + (cells.len() as i32 - 1) * gap;
            let mut x = kx + (kw - total) / 2;
            let y = rows_y + ri as i32 * (kh + gap);
            for (act, halves, label, b) in cells {
                let cw = width(halves);
                keys.push(Key { r: Rect::new(x, y, cw, kh), label, ch: [b], act });
                x += cw + gap;
            }
        }
        // the bottom row: the page, the space bar, the unlock key
        let y = rows_y + 3 * (kh + gap);
        let cells: [(Act, i32, &'static str); 3] = [(Act::Page, 4, if self.page == 0 { "123" } else { "abc" }), (Act::Space, 10, ""), (Act::Enter, 5, "Unlock")];
        let total: i32 = cells.iter().map(|c| width(c.1)).sum::<i32>() + 2 * gap;
        let mut x = kx + (kw - total) / 2;
        for (act, halves, label) in cells {
            let cw = width(halves);
            keys.push(Key { r: Rect::new(x, y, cw, kh), label, ch: [0], act });
            x += cw + gap;
        }
        keys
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
        // the keys
        for (i, k) in self.keys().iter().enumerate() {
            let down = self.pressed == Some(i);
            let (c, a, edge) = match k.act {
                Act::Enter => (0x3A86FF, if down { 255 } else { 215 }, 120),
                Act::Shift | Act::Back | Act::Page => (0xFFFFFF, if down { 120 } else { 30 }, 50),
                _ => (0xFFFFFF, if down { 120 } else { 44 }, 70),
            };
            let rad = k.r.h / 3;
            let _ = l.fill_round(k.r.inflate(1), rad + 1, 0xFFFFFF, edge);
            let _ = l.fill_round(k.r, rad, c, a);
            match k.act {
                Act::Char(_) => {
                    let s = core::str::from_utf8(&k.ch).unwrap_or("?");
                    let _ = l.label(k.r.x + k.r.w / 2 - 10, k.r.y + k.r.h / 2 - 18, FaceId::Large, 0xFFFFFF, 255, s);
                }
                Act::Space => {}
                _ => {
                    let _ = l.label(k.r.x + k.r.w / 2 - k.label.len() as i32 * 9, k.r.y + k.r.h / 2 - 14, FaceId::Title, 0xFFFFFF, 255, k.label);
                }
            }
        }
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
        self.page = 0;
        self.shift = false;
        let (w, h) = self.size;
        let g = GlassSpec { radius: 0, blur: 36, tint: 0x0B1020, tint_alpha: 150, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 };
        let _ = self.win.set_glass(self.w, 0, (0, 0, w, h), g);
        self.draw();
        let _ = self.win.set_rect(self.w, 0, 0, w as u32, h as u32);
    }

    fn unlock(&mut self) {
        self.locked = false;
        self.clear_input();
        let _ = self.win.set_rect(self.w, 0, 0, 0, 0);
        let _ = self.win.clear_glass(self.w, 0);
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

    fn act(&mut self, a: Act, ch: u8) {
        self.note.clear();
        match a {
            Act::Char(_) => {
                if self.text.len() < 120 {
                    self.text.push(ch);
                }
                // (a capital stands for one letter, as on a phone)
                if self.page == 0 && self.shift {
                    self.shift = false;
                }
            }
            Act::Space => {
                if self.text.len() < 120 {
                    self.text.push(b' ');
                }
            }
            Act::Back => {
                if let Some(b) = self.text.last_mut() {
                    *b = 0;
                }
                self.text.pop();
            }
            Act::Shift => self.shift = !self.shift,
            Act::Page => {
                self.page = 1 - self.page;
                self.shift = false;
            }
            Act::Enter => return self.submit(),
        }
        self.dirty = true;
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Key { code, down: true, .. } if code == KEY_POWER && !self.locked => self.lock(),
            Event::Key { code, down: true, mods, .. } if self.locked => match code {
                28 => self.act(Act::Enter, 0),
                14 => self.act(Act::Back, 0),
                57 => self.act(Act::Space, 0),
                c => {
                    if let Some(b) = key_char(c, mods & 1 != 0) {
                        self.act(Act::Char(b), b);
                    }
                }
            },
            Event::Pointer { phase, x, y, .. } if self.locked => {
                let keys = self.keys();
                let hit = keys.iter().position(|k| k.r.inflate(4).contains(x, y));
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
                                let (a, c) = (keys[i].act, keys[i].ch[0]);
                                self.act(a, c);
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

/// A hardware keyboard's key (Linux key codes) as a character, for the keys a passphrase mostly uses.
fn key_char(code: u32, shift: bool) -> Option<u8> {
    const ROWS: [(u32, &[u8]); 3] = [(16, b"qwertyuiop"), (30, b"asdfghjkl"), (44, b"zxcvbnm")];
    for (first, row) in ROWS {
        if code >= first && ((code - first) as usize) < row.len() {
            let c = row[(code - first) as usize];
            return Some(if shift { c.to_ascii_uppercase() } else { c });
        }
    }
    match code {
        2..=10 => Some(b'1' + (code - 2) as u8),
        11 => Some(b'0'),
        12 => Some(if shift { b'_' } else { b'-' }),
        52 => Some(b'.'),
        51 => Some(b','),
        _ => None,
    }
}

fn setup() -> Option<Lock> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let w = win.create(Kind::Lock, (sw, sh), None).ok()?;
    let _ = win.set_title(w, "Lock screen");
    Some(Lock { win, w, size: (sw as i32, sh as i32), locked: false, text: Vec::new(), shift: false, page: 0, pressed: None, note: String::new(), wait_until: 0, dirty: false })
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
