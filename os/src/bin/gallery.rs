#![no_std]
#![no_main]
// Gallery: the photos of the user's media folder (`permission = media`: the folder Camera saves into): a grid of thumbnails (nine a page, newest first), and one photo at a time with Previous, Next, Delete and Grid.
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
/// The thumbnails of the grid's page: image ids `THUMB_ID` + cell.
const THUMB_ID: u32 = 10;
const PER_PAGE: usize = 9;

enum Req {
    /// Look at the folder again and show the newest photo.
    Reload,
    Step(i32),
    Delete,
    /// One photo (an index of the names).
    Open(usize),
    /// The grid, a page further (negative: newer).
    Page(i32),
    Grid,
}

#[derive(Default)]
struct Shared {
    /// The file names, oldest first, and the one shown (an index).
    names: alloc::vec::Vec<String>,
    index: usize,
    picture: Option<(i32, i32)>,
    /// The grid is shown (else one photo), its page (0: the newest photos) and the size of each cell's thumbnail.
    grid: bool,
    page: usize,
    cells: [Option<(i32, i32)>; PER_PAGE],
    note: String,
    req: Option<Req>,
}

struct GalleryView {
    shared: Rc<RefCell<Shared>>,
    keys: [Rect; 4],
    cells: [Rect; PER_PAGE],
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
        let fit = |room: Rect, pw: i32, ph: i32| {
            let (dw, dh) = if room.w * ph <= room.h * pw { (room.w, room.w * ph / pw) } else { (room.h * pw / ph, room.h) };
            Rect::new(room.x + (room.w - dw) / 2, room.y + (room.h - dh) / 2, dw, dh)
        };
        self.keys = [Rect::new(0, 0, 0, 0); 4];
        self.cells = [Rect::new(0, 0, 0, 0); PER_PAGE];
        if sh.names.is_empty() {
            // (photos is a permission the user is asked for: without it the shared folder is not this app's)
            let why = match metallium_programs::permissions::check(metallium_programs::permissions::Permission::Photos) {
                metallium_programs::permissions::Answer::Allowed => "No photos yet. Take one with Camera.",
                metallium_programs::permissions::Answer::Asking => "Gallery needs your permission to see your photos",
                metallium_programs::permissions::Answer::Refused => "Photos are not allowed (Settings, Apps, Gallery)",
            };
            f.text(c.x, top + 24, FaceId::Title, Ink::Dim, why);
            return;
        }
        if sh.grid {
            let pages = sh.names.len().div_ceil(PER_PAGE);
            let (room_h, cols) = (status_y - top - 12, 3);
            let cw = (c.w - (cols - 1) * gap) / cols;
            let ch = (room_h - 2 * gap) / 3;
            for k in 0..PER_PAGE {
                if sh.page * PER_PAGE + k >= sh.names.len() {
                    break;
                }
                let cell = Rect::new(c.x + (k as i32 % cols) * (cw + gap), top + (k as i32 / cols) * (ch + gap), cw, ch);
                self.cells[k] = cell;
                if let Some((pw, ph)) = sh.cells[k] {
                    let _ = f.list().blit_scaled(ImageId(THUMB_ID + k as u32), fit(cell, pw, ph), 8, 255);
                }
            }
            f.text(c.x, status_y, FaceId::Title, Ink::Dim, &format!("{} photos, page {} of {}", sh.names.len(), sh.page + 1, pages));
            let half = (row.w - gap) / 2;
            self.keys[1] = Rect::new(row.x, row.y, half, row.h);
            self.keys[2] = Rect::new(row.x + half + gap, row.y, half, row.h);
            f.button(self.keys[1], Tone::Control, "Newer", self.pressed == Some(1));
            f.button(self.keys[2], Tone::Control, "Older", self.pressed == Some(2));
            return;
        }
        if let Some((pw, ph)) = sh.picture {
            let room = Rect::new(c.x, top, c.w, status_y - top - 12);
            let _ = f.list().blit_scaled(ImageId(PICTURE_ID), fit(room, pw, ph), 12, 255);
        }
        let text = if sh.note.is_empty() { format!("Photo {} of {}  ({})", sh.index + 1, sh.names.len(), sh.names[sh.index]) } else { sh.note.clone() };
        f.text(c.x, status_y, FaceId::Title, Ink::Dim, &text);
        let q = (row.w - 3 * gap) / 4;
        for k in 0..4 {
            self.keys[k] = Rect::new(row.x + k as i32 * (q + gap), row.y, q, row.h);
        }
        f.button(self.keys[1], Tone::Control, "Previous", self.pressed == Some(1));
        f.button(self.keys[2], Tone::Control, "Next", self.pressed == Some(2));
        f.button(self.keys[3], Tone::Control, "Grid", self.pressed == Some(3));
        f.button(self.keys[0], Tone::Card, "Delete", self.pressed == Some(0));
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let hit = (0..4).find(|&i| inside(self.keys[i], x, y)).or_else(|| (0..PER_PAGE).find(|&k| inside(self.cells[k], x, y)).map(|k| 10 + k));
        match phase {
            Phase::Down => {
                self.pressed = hit;
                hit.is_some()
            }
            Phase::Up => {
                let was = self.pressed.take();
                if was.is_some() && was == hit {
                    let mut sh = self.shared.borrow_mut();
                    let grid = sh.grid;
                    let w = was.unwrap();
                    sh.req = Some(match w {
                        10.. => Req::Open(sh.names.len() - 1 - (sh.page * PER_PAGE + (w - 10))),
                        0 => Req::Delete,
                        1 if grid => Req::Page(-1),
                        2 if grid => Req::Page(1),
                        1 => Req::Step(-1),
                        2 => Req::Step(1),
                        _ => Req::Grid,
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
    // (just after the phone starts the data disk may not be there yet: an empty folder is looked at again, about twice a second for 20 seconds)
    let (mut idle, mut retries) = (0u32, 0u32);
    loop {
        idle += 1;
        if idle >= 100 && retries < 40 && shared.borrow().names.is_empty() && shared.borrow().req.is_none() {
            idle = 0;
            retries += 1;
            shared.borrow_mut().req = Some(Req::Reload);
        }
        let req = shared.borrow_mut().req.take();
        if let Some(req) = req {
            let mut sh = shared.borrow_mut();
            sh.note.clear();
            match req {
                Req::Reload => {
                    sh.names = photos::list();
                    sh.index = sh.names.len().saturating_sub(1);
                    sh.grid = true;
                    sh.page = 0;
                }
                Req::Open(i) if i < sh.names.len() => {
                    sh.index = i;
                    sh.grid = false;
                }
                Req::Page(d) => {
                    let pages = sh.names.len().div_ceil(PER_PAGE).max(1) as i32;
                    sh.page = (sh.page as i32 + d).clamp(0, pages - 1) as usize;
                }
                Req::Grid => {
                    sh.grid = true;
                    sh.page = (sh.names.len().saturating_sub(1) - sh.index.min(sh.names.len().saturating_sub(1))) / PER_PAGE;
                }
                Req::Step(d) if !sh.names.is_empty() => {
                    let n = sh.names.len() as i64;
                    sh.index = (sh.index as i64 + d as i64).rem_euclid(n) as usize;
                }
                Req::Delete if !sh.names.is_empty() => {
                    let at = sh.index;
                    let name = sh.names.remove(at);
                    let _ = fs::remove_file(&photos::path(&name));
                    let _ = fs::remove_file(&photos::thumb_path(&photos::path(&name)));
                    let _ = fs::sync();
                    sh.index = sh.index.min(sh.names.len().saturating_sub(1));
                    let pages = sh.names.len().div_ceil(PER_PAGE).max(1);
                    sh.page = sh.page.min(pages - 1);
                }
                _ => {}
            }
            sh.picture = None;
            sh.cells = [None; PER_PAGE];
            let grid = sh.grid;
            let name = if grid { None } else { sh.names.get(sh.index).cloned() };
            let thumbs: alloc::vec::Vec<(usize, String)> = if grid { (0..PER_PAGE).filter_map(|k| sh.names.len().checked_sub(1 + sh.page * PER_PAGE + k).map(|i| (k, sh.names[i].clone()))).collect() } else { alloc::vec::Vec::new() };
            drop(sh);
            win.invalidate();
            // (the grid's thumbnails one at a time, each shown as it arrives; a new request stops the rest)
            for (k, n) in thumbs {
                if shared.borrow().req.is_some() {
                    break;
                }
                if let Some((w, h, px)) = photos::load_thumb(&photos::path(&n)) {
                    if let (Some(window), Some(windows)) = (win.window(), connect()) {
                        if windows.upload_image(window, THUMB_ID + k as u32, w as i32, h as i32, &px).is_ok() {
                            shared.borrow_mut().cells[k] = Some((w as i32, h as i32));
                        }
                    }
                }
                win.invalidate();
                async_rt::sleep(1).await;
            }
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
        // the shared photos folder is asked for at each start until it is allowed (a "no" is asked again once; allowing starts the app again with it)
        let _ = metallium_programs::permissions::request(metallium_programs::permissions::Permission::Photos);
        let shared = Rc::new(RefCell::new(Shared { req: Some(Req::Reload), ..Shared::default() }));
        let win = app::open(ctx, "Gallery", GalleryView { shared: shared.clone(), keys: [Rect::new(0, 0, 0, 0); 4], cells: [Rect::new(0, 0, 0, 0); PER_PAGE], pressed: None });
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
