//! home: the first system UI on the window service. The wallpaper is a photo (an image uploaded to the service), with a status bar and a dock made of glass over it, and a glass card that can be
//! dragged around. It is the shell client (`role = desktop`), so it may have the wallpaper and overlays.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, vec::Vec};
use metallium_draw::{CommandList, FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::*;
use metallium_window::os::Windows;
use metallium_window::proto::{Event, GlassSpec, Kind, Phase};
use metallium_window::Window;

#[derive(Default)]
struct Home;

/// The photo, 540 x 1170, three bytes a pixel (made from the user's picture, cropped to the phone's shape): a data file of the desktop (`os/share/`), not part of the program.
const PHOTO_PATH: &str = "/system/usr/share/desktop/wallpaper.rgb";
const PHOTO_W: i32 = 540;
const PHOTO_H: i32 = 1170;
const PHOTO_ID: u32 = 1;

fn photo_pixels() -> Option<Vec<u32>> {
    let bytes = fs::read(PHOTO_PATH).ok().filter(|b| b.len() == (PHOTO_W * PHOTO_H * 3) as usize)?;
    Some(bytes.chunks_exact(3).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect())
}

/// The photo scaled to cover the screen, centred (what does not fit is cut off at the window's edge).
fn wallpaper(w: i32, h: i32) -> CommandList {
    let mut l = CommandList::new();
    let (sw, sh) = if w * PHOTO_H >= h * PHOTO_W { (w, w * PHOTO_H / PHOTO_W) } else { (h * PHOTO_W / PHOTO_H, h) };
    let _ = l.gradient_v(Rect::new(0, 0, w, h), 0x0B0F2A, 0x05060F);
    let _ = l.push_clip(Rect::new(0, 0, w, h));
    let _ = l.blit_scaled(ImageId(PHOTO_ID), Rect::new((w - sw) / 2, (h - sh) / 2, sw, sh), 0, 255);
    let _ = l.pop_clip();
    l
}

fn status_bar(w: i32, h: i32, t: i32) -> CommandList {
    let mut l = CommandList::new();
    let _ = l.label(h / 4, h / 5, FaceId::Body, 0xFFFFFF, 255, &format!("Metallium  {:02}:{:02}", (t / 600) % 24, (t / 10) % 60));
    let _ = l.label(w - w / 5, h / 5, FaceId::Body, 0xFFFFFF, 255, "5G  100%");
    l
}

fn dock(w: i32, h: i32, pressed: Option<usize>) -> CommandList {
    let mut l = CommandList::new();
    let colors = [0x2EC4B6, 0xFFB703, 0xFB5607, 0x8338EC];
    let s = h * 6 / 10;
    for (i, c) in colors.iter().enumerate() {
        let cx = w * (2 * i as i32 + 1) / 8;
        let r = if pressed == Some(i) { s / 2 - 6 } else { s / 2 };
        let _ = l.disc((cx * 16, h * 8), r * 16, *c, 255);
    }
    l
}

fn card(w: i32, h: i32, moved: bool) -> CommandList {
    let mut l = CommandList::new();
    let _ = l.label(h / 8, h / 8, FaceId::Title, 0xFFFFFF, 255, "Liquid glass");
    let _ = l.label(h / 8, h / 8 + h / 4, FaceId::Body, 0xFFFFFF, 220, if moved { "Drag me around." } else { "Touch and drag." });
    let _ = l.label(h / 8, h / 8 + h / 2, FaceId::Caption, 0xFFFFFF, 160, &format!("{w} x {h}"));
    l
}

struct Ui {
    win: Windows,
    wall: Window,
    bar: Window,
    dock: Window,
    card: Window,
    size: (i32, i32),
    card_rect: (i32, i32, i32, i32),
    drag: Option<(i32, i32)>,
    t: i32,
    dock_pressed: Option<usize>,
    /// The tick of the last event for one of the windows: the wallpaper holds still while someone is using the screen.
    last_input: i32,
}

impl Ui {
    fn layout(&mut self) {
        let (w, h) = self.size;
        let bar_h = (h / 28).max(40);
        let dock_h = (h / 11).max(120);
        let (dw, dh) = (w * 9 / 10, dock_h);
        let _ = self.win.set_rect(self.bar, 0, 0, w as u32, bar_h as u32);
        let _ = self.win.set_rect(self.dock, (w - dw) / 2, h - dh - h / 40, dw as u32, dh as u32);
        let (cw, ch) = (w * 3 / 4, h / 6);
        if self.card_rect.2 != cw {
            self.card_rect = ((w - cw) / 2, h / 3, cw, ch);
        }
        let (x, y, cw, ch) = self.card_rect;
        let _ = self.win.set_rect(self.card, x, y, cw as u32, ch as u32);
        let glass = GlassSpec { radius: (bar_h / 2) as u8, blur: 24, tint_alpha: 36, refract: 6, edge: 10, specular: 90, ..GlassSpec::default() };
        let _ = self.win.set_glass(self.bar, 0, (0, 0, w, bar_h), GlassSpec { radius: 0, ..glass });
        let _ = self.win.set_glass(self.dock, 0, (0, 0, dw, dh), GlassSpec { radius: (dh / 3).min(255) as u8, blur: 28, tint_alpha: 40, refract: 16, edge: 18, ..GlassSpec::default() });
        self.card_glass();
        self.draw_all();
    }

    /// The card's glass: the full look at rest; while it is being dragged the picture behind it changes with every frame, so the bent rim and the colour fringe (the expensive part) wait until it is let go.
    fn card_glass(&self) {
        let (_, _, cw, ch) = self.card_rect;
        let full = GlassSpec { radius: (ch / 4).min(255) as u8, blur: 24, tint_alpha: 30, refract: 20, edge: 24, dispersion: 70, specular: 150, ..GlassSpec::default() };
        let spec = if self.drag.is_some() { GlassSpec { refract: 0, dispersion: 0, clarity: 0, edge: 12, ..full } } else { full };
        let _ = self.win.set_glass(self.card, 0, (0, 0, cw, ch), spec);
    }

    fn draw_all(&mut self) {
        let (w, h) = self.size;
        let (_, _, cw, ch) = self.card_rect;
        let (bar_h, dock_h) = ((h / 28).max(40), (h / 11).max(120));
        let _ = self.win.draw(self.wall, &wallpaper(w, h), false);
        let _ = self.win.draw(self.bar, &status_bar(w, bar_h, self.t), false);
        let _ = self.win.draw(self.dock, &dock(w * 9 / 10, dock_h, self.dock_pressed), false);
        let _ = self.win.draw(self.card, &card(cw, ch, self.drag.is_some()), false);
    }

    fn event(&mut self, e: Event) {
        if matches!(e, Event::Pointer { .. }) {
            self.last_input = self.t;
        }
        match e {
            Event::Configure { window, w, h, .. } if window == self.wall.0 => {
                if (w as i32, h as i32) != self.size && w > 0 {
                    self.size = (w as i32, h as i32);
                    self.layout();
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.card.0 => match phase {
                Phase::Down => {
                    self.drag = Some((x, y));
                    self.card_glass();
                }
                Phase::Move => {
                    if let Some((gx, gy)) = self.drag {
                        let (w, h) = self.size;
                        let (cx, cy, cw, ch) = self.card_rect;
                        self.card_rect = ((cx + x - gx).clamp(0, w - cw), (cy + y - gy).clamp(0, h - ch), cw, ch);
                        let _ = self.win.set_rect(self.card, self.card_rect.0, self.card_rect.1, cw as u32, ch as u32);
                    }
                }
                Phase::Up | Phase::Cancel => {
                    self.drag = None;
                    self.card_glass();
                    let _ = self.win.draw(self.card, &card(self.card_rect.2, self.card_rect.3, false), false);
                }
                Phase::Hover => {}
            },
            Event::Pointer { window, phase, x, .. } if window == self.dock.0 => {
                let dw = self.size.0 * 9 / 10;
                let slot = ((x * 4) / dw.max(1)).clamp(0, 3) as usize;
                self.dock_pressed = if phase == Phase::Down || phase == Phase::Move { Some(slot) } else { None };
                let _ = self.win.draw(self.dock, &dock(dw, (self.size.1 / 11).max(120), self.dock_pressed), false);
            }
            _ => {}
        }
    }
}

/// Connect and make the windows; `None` while the window service is not up yet or has not made this program the desktop (the manager says so a moment after the session starts).
fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let wall = win.create(Kind::Wallpaper, (0, 0), None).ok()?;
    let made = (win.create(Kind::Overlay, (sw, 40), None), win.create(Kind::Overlay, (sw, 120), None), win.create(Kind::Overlay, (sw / 2, sh / 6), None));
    let (Ok(bar), Ok(dock), Ok(card)) = made else {
        for w in [Some(wall), made.0.ok(), made.1.ok(), made.2.ok()].into_iter().flatten() {
            win.destroy(w);
        }
        return None;
    };
    let _ = win.set_title(wall, "Wallpaper");
    let mut ui = Ui { win, wall, bar, dock, card, size: (sw as i32, sh as i32), card_rect: (0, 0, 0, 0), drag: None, t: 0, dock_pressed: None, last_input: -1000 };
    ui.layout();
    Some((win, ui))
}

impl UIAbility for Home {
    fn on_create(&mut self, ctx: &AppContext) {
        ctx.spawn(async move {
            let (win, mut ui) = loop {
                match setup() {
                    Some(x) => break x,
                    None => async_rt::sleep(30).await,
                }
            };
            let t0 = ticks();
            match photo_pixels() {
                Some(px) => match win.upload_image(ui.wall, PHOTO_ID, PHOTO_W, PHOTO_H, &px) {
                    Ok(()) => println!("[home] wallpaper uploaded in {} ticks", ticks() - t0),
                    Err(e) => println!("[home] wallpaper not uploaded: {e:?}"),
                },
                None => println!("[home] no wallpaper file"),
            }
            ui.draw_all();
            println!("[home] up on the window service");
            loop {
                if let Ok(e) = timeout(10, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.t += 1;
                let (w, h) = ui.size;
                if ui.t % 10 == 0 {
                    let _ = win.draw(ui.bar, &status_bar(w, (h / 28).max(40), ui.t), false);
                }
            }
        });
    }
}

metallium_app!(Home);
