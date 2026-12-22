#![no_std]
#![no_main]
// Files: the system's photo picker and share chooser (`role = picker`). The program manager starts it when an app asks for a photo (`picker::pick_photo`) or shares
// a file (`picker::share`). It shows the user's photos (`permission = media`), or the apps that take shared files; what the user chooses goes to the manager, which
// copies the file into the asking (or the chosen) app's own folder and brings that app back. The app never sees the folder this one shows.
extern crate alloc;
#[path = "../photos.rs"]
mod photos;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::picker::{self, Asked};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::os::connect;
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Tone};

/// The thumbnails of the grid's page: image ids `THUMB_ID` + cell.
const THUMB_ID: u32 = 10;
const PER_PAGE: usize = 9;
/// The buttons: Cancel, Newer, Older; the cells and the share rows come after them (`CELL` + index).
const CANCEL: usize = 0;
const NEWER: usize = 1;
const OLDER: usize = 2;
const CELL: usize = 10;

#[derive(Default)]
struct Shared {
    asked: Option<Asked>,
    /// Photo mode: the file names, oldest first, the grid's page (0: newest) and each cell's thumbnail size.
    names: Vec<String>,
    page: usize,
    cells: [Option<(i32, i32)>; PER_PAGE],
    /// Share mode: the apps (id, name).
    targets: Vec<(String, String)>,
    /// Look again at what is asked (the manager brought the picker to the front).
    reload: bool,
    /// The user chose (a photo's name, an app's id; empty: nothing).
    chosen: Option<String>,
}

struct PickerView {
    shared: Rc<RefCell<Shared>>,
    hits: Vec<(Rect, usize)>,
    pressed: Option<usize>,
}

fn inside(r: Rect, x: i32, y: i32) -> bool {
    r.w > 0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl View for PickerView {
    fn draw(&mut self, f: &mut Frame) {
        let sh = self.shared.borrow();
        let title = match &sh.asked {
            Some(Asked::Photo(app)) => format!("A photo for {app}"),
            Some(Asked::Share(app)) => format!("Share from {app}"),
            None => String::from("Files"),
        };
        let top = f.title(&title);
        let c = f.content();
        let line = metallium_window::ui::measure(FaceId::Title, "Ag").1;
        let btn_h = (line * 2).max(96);
        let row = Rect::new(c.x, c.y + c.h - btn_h, c.w, btn_h);
        let gap = 12;
        let status_y = row.y - line - 12;
        self.hits.clear();
        let pressed = self.pressed;
        let mut button = |f: &mut Frame, hits: &mut Vec<(Rect, usize)>, r: Rect, tone: Tone, s: &str, k: usize| {
            f.button(r, tone, s, pressed == Some(k));
            hits.push((r, k));
        };
        match &sh.asked {
            None => {
                f.text(c.x, top + 24, FaceId::Title, Ink::Dim, "Nothing to choose");
                button(f, &mut self.hits, row, Tone::Control, "Close", CANCEL);
            }
            Some(Asked::Share(_)) => {
                if sh.targets.is_empty() {
                    f.text(c.x, top + 24, FaceId::Title, Ink::Dim, "No app takes shared files");
                }
                for (i, (_, name)) in sh.targets.iter().enumerate() {
                    let r = Rect::new(c.x, top + i as i32 * (btn_h + gap), c.w, btn_h);
                    if r.y + r.h > status_y {
                        break;
                    }
                    button(f, &mut self.hits, r, Tone::Card, name, CELL + i);
                }
                button(f, &mut self.hits, row, Tone::Control, "Cancel", CANCEL);
            }
            Some(Asked::Photo(_)) => {
                if sh.names.is_empty() {
                    f.text(c.x, top + 24, FaceId::Title, Ink::Dim, "No photos yet. Take one with Camera.");
                }
                let (room_h, cols) = (status_y - top - 12, 3);
                let cw = (c.w - (cols - 1) * gap) / cols;
                let ch = (room_h - 2 * gap) / 3;
                for k in 0..PER_PAGE {
                    if sh.page * PER_PAGE + k >= sh.names.len() {
                        break;
                    }
                    let cell = Rect::new(c.x + (k as i32 % cols) * (cw + gap), top + (k as i32 / cols) * (ch + gap), cw, ch);
                    self.hits.push((cell, CELL + k));
                    if let Some((pw, ph)) = sh.cells[k] {
                        let (dw, dh) = if cell.w * ph <= cell.h * pw { (cell.w, cell.w * ph / pw) } else { (cell.h * pw / ph, cell.h) };
                        let r = Rect::new(cell.x + (cell.w - dw) / 2, cell.y + (cell.h - dh) / 2, dw, dh);
                        let _ = f.list().blit_scaled(ImageId(THUMB_ID + k as u32), r, 8, if pressed == Some(CELL + k) { 160 } else { 255 });
                    }
                }
                if !sh.names.is_empty() {
                    let pages = sh.names.len().div_ceil(PER_PAGE);
                    f.text(c.x, status_y, FaceId::Title, Ink::Dim, &format!("Tap a photo  (page {} of {pages})", sh.page + 1));
                }
                let third = (row.w - 2 * gap) / 3;
                button(f, &mut self.hits, Rect::new(row.x, row.y, third, row.h), Tone::Control, "Newer", NEWER);
                button(f, &mut self.hits, Rect::new(row.x + third + gap, row.y, third, row.h), Tone::Control, "Older", OLDER);
                button(f, &mut self.hits, Rect::new(row.x + 2 * (third + gap), row.y, third, row.h), Tone::Card, "Cancel", CANCEL);
            }
        }
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let hit = self.hits.iter().find(|(r, _)| inside(*r, x, y)).map(|h| h.1);
        match phase {
            Phase::Down => {
                self.pressed = hit;
                hit.is_some()
            }
            Phase::Up => {
                let was = self.pressed.take();
                if was.is_some() && was == hit {
                    let mut sh = self.shared.borrow_mut();
                    match was.unwrap() {
                        CANCEL => sh.chosen = Some(String::new()),
                        NEWER => {
                            sh.page = sh.page.saturating_sub(1);
                            sh.reload = true;
                        }
                        OLDER => {
                            let pages = sh.names.len().div_ceil(PER_PAGE).max(1);
                            sh.page = (sh.page + 1).min(pages - 1);
                            sh.reload = true;
                        }
                        k => {
                            let i = k - CELL;
                            let pick = match &sh.asked {
                                Some(Asked::Share(_)) => sh.targets.get(i).map(|t| t.0.clone()),
                                _ => sh.names.len().checked_sub(1 + sh.page * PER_PAGE + i).map(|n| sh.names[n].clone()),
                            };
                            sh.chosen = pick;
                        }
                    }
                }
                was.is_some()
            }
            Phase::Cancel => self.pressed.take().is_some(),
            _ => false,
        }
    }
}

async fn pump(win: AppWindow, shared: Rc<RefCell<Shared>>) {
    let mut page_shown = usize::MAX;
    loop {
        let chosen = shared.borrow_mut().chosen.take();
        if let Some(c) = chosen {
            // (the manager copies the file and brings the app back: this one goes to the background)
            println!("[picker] chosen: {}", if c.is_empty() { "nothing" } else { c.as_str() });
            if !picker::done(&c) {
                let _ = metallium_programs::apps::move_to_background();
            }
            let mut sh = shared.borrow_mut();
            sh.asked = None;
            sh.names.clear();
            sh.targets.clear();
            page_shown = usize::MAX;
            drop(sh);
            win.invalidate();
        }
        let reload = core::mem::take(&mut shared.borrow_mut().reload);
        if reload {
            let asked = picker::asked();
            let mut sh = shared.borrow_mut();
            if asked != sh.asked {
                sh.asked = asked;
                sh.page = 0;
                sh.names = if matches!(sh.asked, Some(Asked::Photo(_))) { photos::list() } else { Vec::new() };
                sh.targets = if matches!(sh.asked, Some(Asked::Share(_))) { picker::targets() } else { Vec::new() };
                page_shown = usize::MAX;
            }
            drop(sh);
            win.invalidate();
        }
        // the grid's thumbnails, one at a time, each shown as it arrives
        let (page, photo) = {
            let sh = shared.borrow();
            (sh.page, matches!(sh.asked, Some(Asked::Photo(_))))
        };
        if photo && page != page_shown {
            page_shown = page;
            shared.borrow_mut().cells = [None; PER_PAGE];
            let names: Vec<(usize, String)> = {
                let sh = shared.borrow();
                (0..PER_PAGE).filter_map(|k| sh.names.len().checked_sub(1 + page * PER_PAGE + k).map(|i| (k, sh.names[i].clone()))).collect()
            };
            for (k, n) in names {
                if shared.borrow().reload || shared.borrow().chosen.is_some() {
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
        }
        async_rt::sleep(5).await;
    }
}

#[derive(Default)]
struct PickerApp {
    shared: Option<Rc<RefCell<Shared>>>,
}

impl UIAbility for PickerApp {
    fn on_create(&mut self, ctx: &AppContext) {
        let shared = Rc::new(RefCell::new(Shared { reload: true, ..Shared::default() }));
        let win = app::open(ctx, "Files", PickerView { shared: shared.clone(), hits: Vec::new(), pressed: None });
        let s = shared.clone();
        ctx.spawn(async move { pump(win, s).await });
        self.shared = Some(shared);
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        // (brought to the front for a new question)
        if let Some(s) = &self.shared {
            s.borrow_mut().reload = true;
        }
    }
    fn on_background(&mut self, _ctx: &AppContext) {
        // (left without a choice, with the back button or home: the app that asked hears "nothing")
        if let Some(s) = &self.shared {
            let open = s.borrow().asked.is_some();
            if open {
                let _ = picker::done("");
                let mut sh = s.borrow_mut();
                sh.asked = None;
            }
        }
    }
}

metallium_app!(PickerApp);
