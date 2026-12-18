//! systemui: the system's own windows on the window service: the status bar, and the shade that is pulled down from it (quick tiles and the notifications the program manager keeps).
//! It is the desktop (`role = desktop`, a shell client): its windows are overlays, above the apps and the home screen. The wallpaper and the home screen are `home`'s (the launcher).
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, vec::Vec};
use metallium_draw::{CommandList, FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::notifications::{Entry, Shade};
use metallium_programs::*;
use metallium_window::os::Windows;
use metallium_window::proto::{Event, GlassSpec, Kind, Phase, ShadowSpec};
use metallium_window::Window;

#[derive(Default)]
struct SystemUi;

/// The seconds since boot (the machine has no clock to read here yet), as the home screen shows them too.
fn clock() -> (i64, i64) {
    let s = (ticks() / 100) as i64;
    ((s / 3600) % 24, (s / 60) % 60)
}

fn status_bar(w: i32, h: i32) -> CommandList {
    let mut l = CommandList::new();
    let (hh, mm) = clock();
    let _ = l.label(w / 12, (h - 37) / 2, FaceId::Large, 0xFFFFFF, 255, &format!("{hh:02}:{mm:02}"));
    let _ = l.label(w - w / 4, (h - 37) / 2, FaceId::Large, 0xFFFFFF, 255, "5G  100%");
    l
}

const TILES: [&str; 4] = ["Wi-Fi", "Bluetooth", "Airplane", "Lock"];

/// Where the screen's brightness is kept between boots: the percentage as text (when the data volume is there).
const BRIGHTNESS_PATH: &str = "/data/systemui-brightness";

struct Ui {
    win: Windows,
    bar: Window,
    shade: Option<Window>,
    size: (i32, i32),
    bar_h: i32,
    /// The shade's window was just made: the bar is to be emptied before it is shown.
    shade_made: bool,
    /// How far down the shade reaches (screen pixels, from the top; at most `full()`), where it is going, and the finger that pulls it: (screen y of the touch, the shade's height then).
    shade_h: i32,
    target: i32,
    pull: Option<(i32, i32)>,
    tiles: [bool; 4],
    notes: Vec<Entry>,
    board: Option<Shade>,
    seen: u32,
    /// What the shade's picture was drawn from has changed since it was drawn, and the height the glass was set for.
    dirty: bool,
    glass_h: i32,
    /// The screen's brightness (percent), and whether a finger is on the slider (it does not pull the shade then).
    bright: u8,
    sliding: bool,
    /// Whether the panel has been told `bright` (moves are gathered and sent once per turn of the loop).
    bright_sent: bool,
}

impl Ui {
    /// The brightness slider at the top of the shade (screen coordinates): a rounded bar, lit from its left end to the brightness.
    fn slider(&self) -> Rect {
        let (w, _) = self.size;
        let gap = (w - 4 * (w / 5)) / 5;
        Rect::new(gap, self.bar_h + 40, w - 2 * gap, w / 9)
    }

    /// Where the quick tiles' row starts, under the slider.
    fn tiles_y(&self) -> i32 {
        self.slider().bottom() + 48
    }

    /// A finger on the slider at `x`: the brightness follows it.
    fn slide_to(&mut self, x: i32) {
        let r = self.slider();
        let p = ((x - r.x) * 100 / r.w.max(1)).clamp(0, 100) as u8;
        if p == self.bright {
            return;
        }
        self.bright = p;
        // (the panel and the picture follow once per turn of the loop, in `flush`, not with every move the finger made meanwhile)
        self.bright_sent = false;
        self.dirty = true;
    }

    /// What the moves since the last turn changed: the brightness sent once, the shade drawn once.
    fn flush(&mut self) {
        if !self.bright_sent {
            self.bright_sent = true;
            let _ = self.win.brightness(Some(self.bright));
        }
        if let (true, Some(s)) = (self.dirty, self.shade) {
            let h = self.shade_h;
            self.draw_shade(s, h);
        }
    }

    /// How far down the shade reaches when it is open: the whole screen (its window starts under the status bar).
    fn full(&self) -> i32 {
        self.size.1
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        // (taller than the space home leaves at the top: the bar is see-through, so its text sits a little lower without moving anything of home's)
        self.bar_h = (h / 22).max(40);
        let _ = self.win.set_rect(self.bar, 0, 0, w as u32, self.bar_h as u32);
        // the bar is see-through: only its text is drawn, over whatever is under it
        let _ = self.win.clear_glass(self.bar, 0);
        let _ = self.win.draw(self.bar, &status_bar(w, self.bar_h), false);
    }

    /// The shade's window follows `shade_h`: made when it first reaches below the bar, dropped when it is back above it.
    fn place_shade(&mut self) {
        let (w, _) = self.size;
        let below = self.shade_h;
        if below < 8 {
            if let Some(s) = self.shade.take() {
                self.win.destroy(s);
                // the bar comes back
                self.layout();
            }
            return;
        }
        let s = match self.shade {
            Some(s) => s,
            None => match self.win.create(Kind::Overlay, (w as u32, below as u32), None) {
                Ok(s) => {
                    let _ = self.win.set_title(s, "Shade");
                    // the compositor keeps the finished picture: from here on only the window's size changes while the shade moves
                    let _ = self.win.set_layer(s, true);
                    // (the picture is the whole screen's worth, made once; while the shade moves only how much of it shows changes)
                    let _ = self.win.set_layer_rect_round(s, (0, 0, w as u32, self.full() as u32), 56);
                    // a soft shadow under its lower edge (as under home's panels, but straight down: its sides are the screen's)
                    let _ = self.win.set_shadow(s, 0, Some(ShadowSpec { spread: 34, alpha: 56, dx: 0, dy: 28 }));
                    self.shade = Some(s);
                    self.glass_h = 0;
                    self.dirty = true;
                    self.shade_made = true;
                    s
                }
                Err(_) => return,
            },
        };
        // the shade covers the bar: the bar shows nothing meanwhile (not even blurred under the shade's glass)
        if self.shade_made {
            self.shade_made = false;
            let _ = self.win.clear_glass(self.bar, 0);
            let _ = self.win.draw(self.bar, &CommandList::new(), false);
        }
        let _ = self.win.set_rect(s, 0, 0, w as u32, below as u32);
        self.draw_shade(s, below);
    }

    fn draw_shade(&mut self, s: Window, h: i32) {
        let (w, _) = self.size;
        let _ = h;
        // the glass covers the whole screen under the bar (square corners), set once: the window's size says how much of it shows, blurred at rest and while it moves
        let fh = self.full();
        if self.glass_h != fh {
            let g = GlassSpec { radius: 0, blur: 28, tint: 0x0B1020, tint_alpha: 70, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 };
            let _ = self.win.set_glass(s, 0, (0, 0, w, fh), g);
            self.glass_h = fh;
        }
        // the picture is laid out for the full height and drawn once: while it moves only the window's size changes
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let mut l = CommandList::new();
        let side = w / 5;
        let gap = (w - 4 * side) / 5;
        // the brightness slider, in the tiles' colours: the bar as an inactive tile, its part up to the brightness as an active one over it (rounded at both ends, at
        // least its two corners wide); rounded as the tiles are (a third of the side). No clips: a clip that moves makes the window service draw again everything after
        // it (the tiles and the notifications), with every step of the finger
        let r = self.slider();
        let radius = r.h / 3;
        let fw = (r.w * self.bright as i32 / 100).max(2 * radius);
        let _ = l.fill_round(r, radius, 0x3B4660, 255);
        let _ = l.fill_round(Rect::new(r.x, r.y, fw, r.h), radius, 0x2EC4B6, 255);
        let ty = self.tiles_y();
        for (i, name) in TILES.iter().enumerate() {
            let x = gap + i as i32 * (side + gap);
            // (solid colours: a blended fill costs much more per pixel than a plain one, and the shade is drawn again with every frame of its pull)
            let (c, a) = if self.tiles[i] { (0x2EC4B6, 255) } else { (0x3B4660, 255) };
            let _ = l.fill_round(Rect::new(x, ty, side, side), side / 3, c, a);
            let _ = l.label(x + side / 2 - name.len() as i32 * 7, ty + side + 18, FaceId::Title, 0xFFFFFF, 230, name);
        }
        let y0 = ty + side + 70;
        let _ = l.label(gap, y0, FaceId::Display, 0xFFFFFF, 255, "Notifications");
        if self.notes.is_empty() {
            let _ = l.label(gap, y0 + 90, FaceId::Large, 0xFFFFFF, 170, "Nothing new");
        }
        for (i, n) in self.notes.iter().take(10).enumerate() {
            let y = y0 + 90 + i as i32 * 160;
            let _ = l.fill_round(Rect::new(gap / 2, y, w - gap, 148), 28, 0x2E3850, 255);
            let _ = l.label(gap, y + 12, FaceId::Title, 0xFFFFFF, 180, &n.app);
            let _ = l.label(gap, y + 48, FaceId::Large, 0xFFFFFF, 255, &n.title);
            if !n.text.is_empty() {
                let _ = l.label(gap, y + 98, FaceId::Title, 0xFFFFFF, 210, &n.text);
            }
        }
        let _ = self.win.draw(s, &l, false);
    }

    fn refresh_notes(&mut self) {
        let Some(b) = &self.board else { return };
        let seq = b.sequence();
        if seq != self.seen && seq & 1 == 0 {
            self.seen = seq;
            self.notes = b.snapshot();
            self.dirty = true;
            if let Some(s) = self.shade {
                let h = self.shade_h;
                self.draw_shade(s, h);
            }
        }
    }

    /// One animation step (or none): the shade moves half of the way to where it is going.
    fn step(&mut self) -> bool {
        if self.pull.is_some() || self.shade_h == self.target {
            return false;
        }
        let d = self.target - self.shade_h;
        self.shade_h += if d.abs() <= 24 { d } else { d / 2 };
        if self.shade_h == self.target && self.target <= self.bar_h {
            self.shade_h = 0;
            self.target = 0;
        }
        self.place_shade();
        true
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Configure { window, w, h, .. } if window == self.bar.0 && w > 0 => {
                let _ = h;
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.bar.0 || self.shade.is_some_and(|s| s.0 == window) => {
                // (the shade covers the screen from the top, the bar too, so a window's y is the screen's)
                let sy = y;
                match phase {
                    Phase::Down => {
                        // (on the slider, a finger sets the brightness and does not move the shade)
                        if self.shade.is_some_and(|s| s.0 == window) && self.shade_h >= self.full() && self.slider().inflate(16).contains(x, y) {
                            self.sliding = true;
                            self.pull = None;
                            self.slide_to(x);
                            return;
                        }
                        self.pull = Some((sy, self.shade_h));
                        if let Some(s) = self.shade {
                            if window == s.0 {
                                // a tile toggles when it is touched
                                let (w, _) = self.size;
                                let side = w / 5;
                                let gap = (w - 4 * side) / 5;
                                let ty = self.tiles_y();
                                if (ty..ty + side).contains(&y) {
                                    for i in 0..4 {
                                        let tx = gap + i as i32 * (side + gap);
                                        if (tx..tx + side).contains(&x) {
                                            if i == 3 {
                                                // Lock: the lock screen comes up over everything, and the shade is closed behind it
                                                let bar = self.bar;
                                                self.pull = None;
                                                self.shade_h = 0;
                                                self.target = 0;
                                                self.place_shade();
                                                let _ = self.win.lock(bar);
                                                return;
                                            }
                                            self.tiles[i] = !self.tiles[i];
                                            self.dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Phase::Move if self.sliding => self.slide_to(x),
                    Phase::Up | Phase::Cancel if self.sliding => {
                        self.sliding = false;
                        let saved = fs::write(BRIGHTNESS_PATH, format!("{}\n", self.bright).as_bytes()).is_ok();
                        println!("[systemui] brightness {} %{}", self.bright, if saved { ", saved" } else { " (not saved)" });
                    }
                    Phase::Move => {
                        if let Some((y0, h0)) = self.pull {
                            let h = (h0 + sy - y0).clamp(0, self.full());
                            if h != self.shade_h && (sy - y0).abs() > 6 {
                                self.shade_h = h;
                                self.target = h;
                                self.place_shade();
                            }
                        }
                    }
                    Phase::Up | Phase::Cancel => {
                        if let Some((_, h0)) = self.pull.take() {
                            // it settles where the finger was taking it: pulled down opens it, pushed up closes it (a touch that did not move leaves it as it was)
                            let moved = self.shade_h - h0;
                            self.target = if moved > 0 || (moved == 0 && h0 > 0) { self.full() } else { 0 };
                            if self.target == 0 && self.shade_h == 0 {
                                return;
                            }
                            if self.shade_h == self.target {
                                self.place_shade();
                            }
                        }
                    }
                    Phase::Hover => {}
                }
            }
            _ => {}
        }
    }
}

fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let bar = win.create(Kind::Overlay, (sw, 40), None).ok()?;
    let _ = win.set_title(bar, "Status bar");
    let mut ui = Ui { win, bar, shade: None, size: (sw as i32, sh as i32), bar_h: 40, shade_made: false, shade_h: 0, target: 0, pull: None, tiles: [true, false, false, false], notes: Vec::new(), board: Shade::attach().ok(), seen: 1, dirty: true, glass_h: 0, bright: 100, bright_sent: true, sliding: false };
    // the brightness kept from before (set again: the compositor starts at full), or the compositor's
    let kept = fs::read_to_string(BRIGHTNESS_PATH).ok().and_then(|t| t.trim().parse::<u8>().ok()).filter(|p| *p <= 100);
    ui.bright = match kept {
        Some(p) => {
            println!("[systemui] brightness {p} % kept from before");
            ui.win.brightness(Some(p)).unwrap_or(p)
        }
        None => ui.win.brightness(None).unwrap_or(100),
    };
    ui.layout();
    Some((win, ui))
}

impl UIAbility for SystemUi {
    fn on_create(&mut self, ctx: &AppContext) {
        ctx.spawn(async move {
            let (win, mut ui) = loop {
                match setup() {
                    Some(x) => break x,
                    None => async_rt::sleep(30).await,
                }
            };
            println!("[systemui] up on the window service (notification board {})", if ui.board.is_some() { "attached" } else { "not available" });
            let mut n = 0u32;
            loop {
                // (short waits while the shade moves, longer ones at rest)
                let wait = if ui.pull.is_some() || ui.shade_h != ui.target { 2 } else { 10 };
                if let Ok(e) = timeout(wait, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.flush();
                ui.step();
                n += 1;
                if n % 5 == 0 {
                    ui.refresh_notes();
                }
                // (not while the shade is down: the bar is cleared then, and drawing it again changes what is under the shade's kept picture, which is made again each time)
                if n % 50 == 0 && ui.shade.is_none() {
                    let (w, _) = ui.size;
                    let _ = win.draw(ui.bar, &status_bar(w, ui.bar_h), false);
                }
            }
        });
    }
}

metallium_app!(SystemUi);
