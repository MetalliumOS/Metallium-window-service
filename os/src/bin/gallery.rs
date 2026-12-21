#![no_std]
#![no_main]
// Gallery: the photos of the user's media folder (`permission = media`: the folder Camera saves into), one at a time, with Previous, Next and Delete.
extern crate alloc;
#[path = "../photos.rs"]
mod photos;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;
use metallium_draw::{FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::fs;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::os::connect;
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Tone};

const PICTURE_ID: u32 = 1;

enum Req {
    /// Look at the folder again and show the newest photo.
    Reload,
    Step(i32),
    Delete,
}

#[derive(Default)]
struct Shared {
    /// The file names, oldest first, and the one shown (an index).
    names: alloc::vec::Vec<String>,
    index: usize,
    picture: Option<(i32, i32)>,
    note: String,
    req: Option<Req>,
}

struct GalleryView {
    shared: Rc<RefCell<Shared>>,
    keys: [Rect; 3],
    pressed: Option<usize>,
}

fn inside(r: Rect, x: i32, y: i32) -> bool {
    r.w > 0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl View for GalleryView {
    fn draw(&mut self, f: &mut Frame) {
        let top = f.title("Gallery");
        let c = f.content();
        let sh = self.shared.borrow();
        let line = metallium_window::ui::measure(FaceId::Title, "Ag").1;
        let btn_h = (line * 2).max(96);
        let row = Rect::new(c.x, c.y + c.h - btn_h, c.w, btn_h);
        let gap = 12;
        let status_y = row.y - line - 12;
        if sh.names.is_empty() {
            f.text(c.x, top + 24, FaceId::Title, Ink::Dim, "No photos yet. Take one with Camera.");
            self.keys = [Rect::new(0, 0, 0, 0); 3];
            return;
        }
        if let Some((pw, ph)) = sh.picture {
            let (room_w, room_h) = (c.w, status_y - top - 12);
            let (dw, dh) = if room_w * ph <= room_h * pw { (room_w, room_w * ph / pw) } else { (room_h * pw / ph, room_h) };
            let _ = f.list().blit_scaled(ImageId(PICTURE_ID), Rect::new(c.x + (c.w - dw) / 2, top + (room_h - dh) / 2, dw, dh), 12, 255);
        }
        let text = if sh.note.is_empty() { format!("Photo {} of {}  ({})", sh.index + 1, sh.names.len(), sh.names[sh.index]) } else { sh.note.clone() };
        f.text(c.x, status_y, FaceId::Title, Ink::Dim, &text);
        let third = (row.w - 2 * gap) / 3;
        self.keys = [Rect::new(row.x + 2 * (third + gap), row.y, third, row.h), Rect::new(row.x, row.y, third, row.h), Rect::new(row.x + third + gap, row.y, third, row.h)];
        f.button(self.keys[1], Tone::Control, "Previous", self.pressed == Some(1));
        f.button(self.keys[2], Tone::Control, "Next", self.pressed == Some(2));
        f.button(self.keys[0], Tone::Card, "Delete", self.pressed == Some(0));
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let hit = (0..3).find(|&i| inside(self.keys[i], x, y));
        match phase {
            Phase::Down => {
                self.pressed = hit;
                hit.is_some()
            }
            Phase::Up => {
                let was = self.pressed.take();
                if was.is_some() && was == hit {
                    self.shared.borrow_mut().req = Some(match was.unwrap() {
                        0 => Req::Delete,
                        1 => Req::Step(-1),
                        _ => Req::Step(1),
                    });
                }
                was.is_some()
            }
            Phase::Cancel => self.pressed.take().is_some(),
            _ => false,
        }
    }
}

async fn pump(win: AppWindow, shared: Rc<RefCell<Shared>>) {
    loop {
        let req = shared.borrow_mut().req.take();
        if let Some(req) = req {
            let mut sh = shared.borrow_mut();
            sh.note.clear();
            match req {
                Req::Reload => {
                    sh.names = photos::list();
                    sh.index = sh.names.len().saturating_sub(1);
                }
                Req::Step(d) if !sh.names.is_empty() => {
                    let n = sh.names.len() as i64;
                    sh.index = (sh.index as i64 + d as i64).rem_euclid(n) as usize;
                }
                Req::Delete if !sh.names.is_empty() => {
                    let at = sh.index;
                    let name = sh.names.remove(at);
                    let _ = fs::remove_file(&photos::path(&name));
                    let _ = fs::sync();
                    sh.index = sh.index.min(sh.names.len().saturating_sub(1));
                }
                _ => {}
            }
            sh.picture = None;
            let name = sh.names.get(sh.index).cloned();
            drop(sh);
            if let Some(name) = name {
                match photos::load_small(&photos::path(&name)) {
                    Some((w, h, px)) => {
                        if let (Some(window), Some(windows)) = (win.window(), connect()) {
                            if windows.upload_image(window, PICTURE_ID, w as i32, h as i32, &px).is_ok() {
                                shared.borrow_mut().picture = Some((w as i32, h as i32));
                            }
                        }
                    }
                    None => shared.borrow_mut().note = String::from("Could not read the photo"),
                }
            }
            win.invalidate();
        }
        async_rt::sleep(5).await;
    }
}

#[derive(Default)]
struct GalleryApp {
    shared: Option<Rc<RefCell<Shared>>>,
}

impl UIAbility for GalleryApp {
    fn on_create(&mut self, ctx: &AppContext) {
        let shared = Rc::new(RefCell::new(Shared { req: Some(Req::Reload), ..Shared::default() }));
        let win = app::open(ctx, "Gallery", GalleryView { shared: shared.clone(), keys: [Rect::new(0, 0, 0, 0); 3], pressed: None });
        let s = shared.clone();
        ctx.spawn(async move { pump(win, s).await });
        self.shared = Some(shared);
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        // (new photos may have been taken meanwhile)
        if let Some(s) = &self.shared {
            s.borrow_mut().req = Some(Req::Reload);
        }
    }
}

metallium_app!(GalleryApp);
