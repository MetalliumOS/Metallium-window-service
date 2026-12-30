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
/// Screen recordings (`REC_nnnn_ppp.mrec`, part after part, made by SystemUI's recorder; the format is described by `REC_DIR` there): a recording is the name `REC_nnnn`.
const VIDEO_DIR: &str = "/data/Videos";

fn video_list() -> alloc::vec::Vec<String> {
    let mut v: alloc::vec::Vec<String> = fs::read_dir(VIDEO_DIR).map(|d| d.into_iter().filter(|e| !e.is_dir && e.name.starts_with("REC_") && e.name.ends_with("_000.mrec")).map(|e| String::from(&e.name[..8])).collect()).unwrap_or_default();
    v.sort();
    v
}

/// A recording being played: the part's file (and which part it is), the picture size, when it began (ticks), the time of the frame that comes next, and room for a frame.
struct Player {
    name: String,
    part: u32,
    file: fs::File,
    w: u32,
    h: u32,
    started: u64,
    next: Option<(u32, usize)>,
    buf: alloc::vec::Vec<u8>,
    /// Frames applied, and the last time (ms) of one, for the log.
    frames: u32,
    last_t: u32,
    shows: u32,
    show_err: i64,
}

/// A part's file, its header read: (file, width, height).
fn open_part(name: &str, part: u32) -> Option<(fs::File, u32, u32)> {
    use metallium_programs::io::Read;
    let mut file = fs::File::open(&format!("{VIDEO_DIR}/{name}_{part:03}.mrec")).ok()?;
    let mut head = [0u8; 16];
    file.read_exact(&mut head).ok()?;
    let (w, h) = (u32::from_le_bytes([head[8], head[9], head[10], head[11]]), u32::from_le_bytes([head[12], head[13], head[14], head[15]]));
    if &head[..5] != b"MREC2" || !(1..=2048).contains(&w) || !(1..=4096).contains(&h) {
        return None;
    }
    Some((file, w, h))
}

fn open_player(name: &str) -> Option<Player> {
    let (file, w, h) = open_part(name, 0)?;
    Some(Player { name: String::from(name), part: 0, file, w, h, started: 0, next: None, buf: alloc::vec::Vec::new(), frames: 0, last_t: 0, shows: 0, show_err: 0 })
}

/// Put one frame's changes (see `REC_DIR` in SystemUI) on the picture `px`.
fn apply_frame(px: &mut [u32], data: &[u8]) {
    let (mut pos, mut at) = (0usize, 0usize);
    while pos < px.len() && at + 4 <= data.len() {
        let skip = u16::from_le_bytes([data[at], data[at + 1]]) as usize;
        let n = u16::from_le_bytes([data[at + 2], data[at + 3]]) as usize;
        at += 4;
        pos += skip;
        let n = n.min(px.len().saturating_sub(pos)).min((data.len() - at) / 2);
        for k in 0..n {
            let v = u16::from_le_bytes([data[at + 2 * k], data[at + 2 * k + 1]]) as u32;
            let (r, g, b) = ((v >> 11) & 31, (v >> 5) & 63, v & 31);
            px[pos + k] = (r << 3 | r >> 2) << 16 | (g << 2 | g >> 4) << 8 | (b << 3 | b >> 2);
        }
        at += 2 * n;
        pos += n;
    }
}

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
    /// The list of recordings; one of them (an index counted from the newest); the one playing again from its start; deleted.
    Videos,
    Play(usize),
    Replay,
    DeleteVideo,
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
    /// Recordings: the names (oldest first), what is shown (0 photos, 1 the list, 2 one playing), the one playing, its picture's size, and where the view leaves room for it.
    videos: alloc::vec::Vec<String>,
    vmode: u8,
    vplay: String,
    vsize: (u32, u32),
    vdest: core::cell::Cell<Option<Rect>>,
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
    fn refresh(&mut self) {
        self.shared.borrow_mut().req = Some(Req::Reload);
    }

    fn can_refresh(&self) -> bool {
        self.shared.borrow().vmode != 2
    }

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
        if sh.vmode == 1 {
            // the recordings, newest first, a row each
            let rh = 104;
            for k in 0..PER_PAGE {
                let Some(i) = sh.videos.len().checked_sub(1 + k) else { break };
                let cell = Rect::new(c.x, top + k as i32 * (rh + 10), c.w, rh);
                self.cells[k] = cell;
                f.button(cell, Tone::Control, &sh.videos[i], self.pressed == Some(10 + k));
            }
            if sh.videos.is_empty() {
                f.text(c.x, top + 24, FaceId::Title, Ink::Dim, "No recordings yet. Start one in the quick settings.");
            }
            self.keys[1] = row;
            f.button(self.keys[1], Tone::Control, "Photos", self.pressed == Some(1));
            return;
        }
        if sh.vmode == 2 {
            let (pw, ph) = (sh.vsize.0 as i32, sh.vsize.1 as i32);
            let room = Rect::new(c.x, top, c.w, status_y - top - 12);
            // (nothing is drawn where the recording shows: it is the window's surface)
            let at = fit(room, pw.max(1), ph.max(1));
            sh.vdest.set(Some(at));
            f.see_through(at);
            let text = if sh.note.is_empty() { sh.vplay.clone() } else { format!("{}  ({})", sh.vplay, sh.note) };
            f.text(c.x, status_y, FaceId::Title, Ink::Dim, &text);
            let q = (row.w - 3 * gap) / 4;
            for k in [0usize, 1, 3] {
                self.keys[k] = Rect::new(row.x + k as i32 * (q + gap), row.y, q, row.h);
            }
            f.button(self.keys[0], Tone::Card, "Delete", self.pressed == Some(0));
            f.button(self.keys[1], Tone::Control, "Replay", self.pressed == Some(1));
            f.button(self.keys[3], Tone::Control, "List", self.pressed == Some(3));
            return;
        }
        if sh.names.is_empty() {
            self.keys[3] = row;
            f.button(self.keys[3], Tone::Control, "Videos", self.pressed == Some(3));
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
            let third = (row.w - 2 * gap) / 3;
            self.keys[1] = Rect::new(row.x, row.y, third, row.h);
            self.keys[2] = Rect::new(row.x + third + gap, row.y, third, row.h);
            self.keys[3] = Rect::new(row.x + 2 * (third + gap), row.y, third, row.h);
            f.button(self.keys[1], Tone::Control, "Newer", self.pressed == Some(1));
            f.button(self.keys[2], Tone::Control, "Older", self.pressed == Some(2));
            f.button(self.keys[3], Tone::Control, "Videos", self.pressed == Some(3));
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
                    let vmode = sh.vmode;
                    sh.req = Some(match w {
                        10.. if vmode == 1 => Req::Play(w - 10),
                        0 if vmode == 2 => Req::DeleteVideo,
                        1 if vmode == 2 => Req::Replay,
                        3 if vmode == 2 => Req::Videos,
                        1 if vmode == 1 => Req::Grid,
                        3 if grid || vmode == 0 && sh.names.is_empty() => Req::Videos,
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
    // a recording being played, and the surface its frames are written to
    let mut player: Option<Player> = None;
    let mut surface: Option<metallium_window::os::Surface> = None;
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
            // (a recording to start playing, once the shared state is let go)
            let mut start_video: Option<String> = None;
            // anything but a recording's own requests (and a look at the folder again, which keeps what is shown) goes back to the photos
            if sh.vmode != 0 && !matches!(req, Req::Videos | Req::Play(_) | Req::Replay | Req::DeleteVideo | Req::Reload) {
                sh.vmode = 0;
                player = None;
            }
            match req {
                Req::Reload if sh.vmode != 0 => {
                    sh.videos = video_list();
                }
                Req::Videos => {
                    sh.vmode = 1;
                    sh.videos = video_list();
                    player = None;
                }
                Req::Play(k) => {
                    if let Some(i) = sh.videos.len().checked_sub(1 + k) {
                        let name = sh.videos[i].clone();
                        sh.vplay = name.clone();
                        sh.vmode = 2;
                        start_video = Some(name);
                    }
                }
                Req::Replay => {
                    start_video = Some(sh.vplay.clone());
                }
                Req::DeleteVideo => {
                    let name = core::mem::take(&mut sh.vplay);
                    player = None;
                    for part in 0..1000 {
                        if fs::remove_file(&format!("{VIDEO_DIR}/{name}_{part:03}.mrec")).is_err() {
                            break;
                        }
                    }
                    let _ = fs::sync();
                    sh.videos = video_list();
                    sh.vmode = 1;
                }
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
            let grid = sh.grid && sh.vmode == 0;
            let name = if grid || sh.vmode != 0 { None } else { sh.names.get(sh.index).cloned() };
            let vmode = sh.vmode;
            let thumbs: alloc::vec::Vec<(usize, String)> = if grid { (0..PER_PAGE).filter_map(|k| sh.names.len().checked_sub(1 + sh.page * PER_PAGE + k).map(|i| (k, sh.names[i].clone()))).collect() } else { alloc::vec::Vec::new() };
            drop(sh);
            if vmode != 2 && surface.is_some() {
                surface = None;
                if let (Some(window), Some(windows)) = (win.window(), connect()) {
                    let _ = windows.surface_off(window);
                }
            }
            if let Some(name) = start_video {
                player = open_player(&name);
                match &player {
                    Some(p) => {
                        shared.borrow_mut().vsize = (p.w, p.h);
                        if surface.as_ref().is_none_or(|s| s.size() != (p.w, p.h)) {
                            surface = win.surface((p.w, p.h));
                        }
                        if let Some(s) = surface.as_mut() {
                            s.pixels().fill(0);
                        }
                        if surface.is_none() {
                            player = None;
                            shared.borrow_mut().note = String::from("Could not show it");
                        }
                    }
                    None => shared.borrow_mut().note = String::from("Could not read the recording"),
                }
            }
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
        // a recording playing: the frames that are due (each one is what changed since the last, so none is skipped), then the picture is shown
        if let Some(p) = player.as_mut() {
            use metallium_programs::io::Read;
            let now = metallium_programs::ticks();
            if p.started == 0 {
                p.started = now;
            }
            let elapsed = now.saturating_sub(p.started) * 10;
            let (mut done, mut changed) = (false, false);
            loop {
                if p.next.is_none() {
                    let mut head = [0u8; 8];
                    if p.file.read_exact(&mut head).is_err() {
                        // (the part is over: the next one, if there is one)
                        match open_part(&p.name, p.part + 1) {
                            Some((f, w, h)) if (w, h) == (p.w, p.h) => {
                                p.file = f;
                                p.part += 1;
                                continue;
                            }
                            _ => {
                                done = true;
                                break;
                            }
                        }
                    }
                    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
                    if len > 8 << 20 {
                        done = true;
                        break;
                    }
                    p.next = Some((u32::from_le_bytes([head[0], head[1], head[2], head[3]]), len));
                }
                let (t, len) = p.next.unwrap_or((0, 0));
                if t as u64 > elapsed {
                    break;
                }
                p.buf.resize(len, 0);
                if p.file.read_exact(&mut p.buf).is_err() {
                    done = true;
                    break;
                }
                p.next = None;
                if let Some(s) = surface.as_mut() {
                    apply_frame(s.pixels(), &p.buf);
                    changed = true;
                }
                p.frames += 1;
                p.last_t = t;
            }
            if changed {
                let dest = shared.borrow().vdest.get();
                if let (Some(s), Some(d)) = (surface.as_ref(), dest) {
                    match s.show((d.x, d.y, d.w as u32, d.h as u32), false) {
                        Ok(()) => p.shows += 1,
                        Err(e) => p.show_err = e.0,
                    }
                }
            }
            if done {
                println!("[gallery] played {}: {} frames up to {} ms, shown {} times (last error {}), dest {:?}", p.name, p.frames, p.last_t, p.shows, p.show_err, shared.borrow().vdest.get().map(|d| (d.x, d.y, d.w, d.h)));
                player = None;
                shared.borrow_mut().note = String::from("finished");
                win.invalidate();
            }
        }
        async_rt::sleep(if player.is_some() { 1 } else { 5 }).await;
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
