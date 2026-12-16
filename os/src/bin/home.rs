//! home: the home screen (the launcher, `role = launcher`) on the window service: the photo wallpaper (an image uploaded to the service), a clock widget, a grid of app icons and a dock, the
//! widget and the dock made of glass over the photo. Its windows are under the apps; the status bar and the shade are `systemui`'s.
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

/// The seconds since boot (the machine has no clock to read here yet), as the system UI shows them too.
fn clock() -> (i64, i64) {
    let s = (ticks() / 100) as i64;
    ((s / 3600) % 24, (s / 60) % 60)
}

/// The clock widget: the time large, a line under it.
fn widget_list(w: i32, h: i32) -> CommandList {
    let mut l = CommandList::new();
    let (hh, mm) = clock();
    let _ = l.text(w / 12, h / 7, 7, 0xFFFFFF, 255, &format!("{hh:02}:{mm:02}"));
    let _ = l.label(w / 12, h * 6 / 10, FaceId::Body, 0xFFFFFF, 210, "Metallium-OS");
    l
}

const APPS: [(&str, u32); 8] = [("Phone", 0x2EC4B6), ("Messages", 0x3A86FF), ("Camera", 0xFB5607), ("Photos", 0xFFB703), ("Music", 0xFF006E), ("Files", 0x8338EC), ("Maps", 0x06D6A0), ("Settings", 0x8D99AE)];

/// The icon grid: four to a row, a rounded square and its name under it.
fn grid_list(w: i32, h: i32, pressed: Option<usize>) -> CommandList {
    let mut l = CommandList::new();
    let (cols, rows) = (4, 2);
    let (cw, ch) = (w / cols, h / rows);
    // (the icon leaves room for its name under it, in a cell of any shape)
    let s = cw.min(ch) * 6 / 10;
    for (i, (name, c)) in APPS.iter().enumerate() {
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let size = if pressed == Some(i) { s - 10 } else { s };
        let (x, y) = (col * cw + (cw - size) / 2, row * ch + (ch - s) / 4 + (s - size) / 2);
        let _ = l.fill_round(Rect::new(x, y, size, size), size / 4, *c, 255);
        let _ = l.label(col * cw + cw / 2 - (name.len() as i32) * 5, y + s + 14, FaceId::Caption, 0xFFFFFF, 235, name);
    }
    l
}

fn dock_list(w: i32, h: i32, pressed: Option<usize>) -> CommandList {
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

struct Ui {
    win: Windows,
    wall: Window,
    widget: Window,
    grid: Window,
    dock: Window,
    size: (i32, i32),
    pressed: Option<usize>,
    dock_pressed: Option<usize>,
}

impl Ui {
    /// Where the pieces sit: the widget near the top (under the status bar), the icon grid in the middle, the dock at the bottom.
    fn rects(&self) -> [(i32, i32, i32, i32); 3] {
        let (w, h) = self.size;
        let (dw, dh) = (w * 9 / 10, (h / 11).max(120));
        let widget = (w / 20, (h / 28).max(40) + h / 40, w * 9 / 10, h / 7);
        let grid = (w / 20, h * 3 / 10, w * 9 / 10, h * 2 / 5);
        let dock = ((w - dw) / 2, h - dh - h / 40, dw, dh);
        [widget, grid, dock]
    }

    fn layout(&mut self) {
        let [widget, grid, dock] = self.rects();
        for (win, r) in [(self.widget, widget), (self.grid, grid), (self.dock, dock)] {
            let _ = self.win.set_rect(win, r.0, r.1, r.2 as u32, r.3 as u32);
        }
        let full = GlassSpec { radius: (widget.3 / 4).min(255) as u8, blur: 24, tint_alpha: 30, refract: 20, edge: 24, dispersion: 70, specular: 150, ..GlassSpec::default() };
        let _ = self.win.set_glass(self.widget, 0, (0, 0, widget.2, widget.3), full);
        let _ = self.win.set_glass(self.dock, 0, (0, 0, dock.2, dock.3), GlassSpec { radius: (dock.3 / 3).min(255) as u8, blur: 28, tint_alpha: 40, refract: 16, edge: 18, ..GlassSpec::default() });
        self.draw_all();
    }

    fn draw_all(&mut self) {
        let (w, h) = self.size;
        let [widget, grid, dock] = self.rects();
        let _ = self.win.draw(self.wall, &wallpaper(w, h), false);
        let _ = self.win.draw(self.widget, &widget_list(widget.2, widget.3), false);
        let _ = self.win.draw(self.grid, &grid_list(grid.2, grid.3, self.pressed), false);
        let _ = self.win.draw(self.dock, &dock_list(dock.2, dock.3, self.dock_pressed), false);
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Configure { window, w, h, .. } if window == self.wall.0 => {
                if (w as i32, h as i32) != self.size && w > 0 {
                    self.size = (w as i32, h as i32);
                    self.layout();
                }
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.grid.0 => {
                let g = self.rects()[1];
                let (col, row) = ((x * 4 / g.2.max(1)).clamp(0, 3), (y * 2 / g.3.max(1)).clamp(0, 1));
                self.pressed = if matches!(phase, Phase::Down | Phase::Move) { Some((row * 4 + col) as usize) } else { None };
                let _ = self.win.draw(self.grid, &grid_list(g.2, g.3, self.pressed), false);
            }
            Event::Pointer { window, phase, x, .. } if window == self.dock.0 => {
                let d = self.rects()[2];
                let slot = ((x * 4) / d.2.max(1)).clamp(0, 3) as usize;
                self.dock_pressed = if matches!(phase, Phase::Down | Phase::Move) { Some(slot) } else { None };
                let _ = self.win.draw(self.dock, &dock_list(d.2, d.3, self.dock_pressed), false);
            }
            _ => {}
        }
    }
}

/// Connect and make the windows; `None` while the window service is not up yet or has not made this program the launcher (the manager says so a moment after the session starts).
fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let wall = win.create(Kind::Wallpaper, (0, 0), None).ok()?;
    let made = (win.create(Kind::Home, (sw / 2, sh / 7), None), win.create(Kind::Home, (sw / 2, sh / 3), None), win.create(Kind::Home, (sw / 2, 120), None));
    let (Ok(widget), Ok(grid), Ok(dock)) = made else {
        for w in [Some(wall), made.0.ok(), made.1.ok(), made.2.ok()].into_iter().flatten() {
            win.destroy(w);
        }
        return None;
    };
    let _ = win.set_title(wall, "Wallpaper");
    let mut ui = Ui { win, wall, widget, grid, dock, size: (sw as i32, sh as i32), pressed: None, dock_pressed: None };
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
            let mut n = 0u32;
            loop {
                if let Ok(e) = timeout(10, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                n += 1;
                if n % 50 == 0 {
                    let w = ui.rects()[0];
                    let _ = win.draw(ui.widget, &widget_list(w.2, w.3), false);
                }
            }
        });
    }
}

metallium_app!(Home);
