#![no_std]
#![no_main]
// Camera: a viewfinder on the window service. It opens the camera (`ctx.media().camera()`, `permission = camera`) while it is in front, takes a frame every few ticks, builds a small
// picture from it with the camera stack's software image steps (`metallium_camera::develop_quads`), gives the window that picture (`upload_image`) and draws it scaled to the screen.
// Left to the background it closes the camera, so another program can have it. The frames are the rear sensor's (or, on a build without the sensor link, the receiver's test pattern).
extern crate alloc;
#[path = "../photos.rs"]
mod photos;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_camera::{develop, develop_quads, Bayer, Ccm, Gains, Params, Tone as IspTone};
use metallium_draw::{FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::fs;
use metallium_programs::io::Write;
use metallium_programs::media::{CameraError, Media};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::os::connect;
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Tone};

/// The picture's id in the window, and how many quads apart its pixels are (2: a quarter of the sensor's size).
const PICTURE_ID: u32 = 1;
const STEP: usize = 2;
/// The id of the picture of a saved photo being looked at.
const REVIEW_ID: u32 = 2;

/// What the view asks of the pump.
enum Req {
    /// Look at the latest photo.
    Open,
    /// The next (+1) or previous (-1) photo.
    Step(i32),
    /// Back to the viewfinder.
    Leave,
}

#[derive(Default)]
struct Shared {
    /// What to say under the picture.
    status: String,
    /// The picture's size, once there is one.
    picture: Option<(i32, i32)>,
    /// The frames shown since the camera was opened, and the receiver's counter of the last.
    shown: u64,
    sequence: u64,
    /// The shutter was pressed: the next frame is kept.
    take: bool,
    /// What the last photo came to (shown under the picture for a while).
    saved: String,
    /// Looking at saved photos: which one (from 1) of how many, and the size of its picture.
    review: bool,
    index: u32,
    count: u32,
    review_pic: Option<(i32, i32)>,
    req: Option<Req>,
}

struct CameraView {
    shared: Rc<RefCell<Shared>>,
    /// The buttons of the last draw: shutter, photos (or previous), next; and the one a finger is on.
    keys: [Rect; 3],
    pressed: Option<usize>,
}

fn inside(r: Rect, x: i32, y: i32) -> bool {
    r.w > 0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl View for CameraView {
    fn draw(&mut self, f: &mut Frame) {
        let top = f.title("Camera");
        let c = f.content();
        let sh = self.shared.borrow();
        let line = ui_line_height();
        // the buttons at the bottom, the status line above them, the picture in what is left
        let btn_h = (line * 2).max(96);
        let row = Rect::new(c.x, c.y + c.h - btn_h, c.w, btn_h);
        let gap = 12;
        let status_y = row.y - line - 12;
        let (id, pic) = if sh.review { (REVIEW_ID, sh.review_pic) } else { (PICTURE_ID, sh.picture) };
        if let Some((pw, ph)) = pic {
            let (room_w, room_h) = (c.w, status_y - top - 12);
            let (dw, dh) = if room_w * ph <= room_h * pw { (room_w, room_w * ph / pw) } else { (room_h * pw / ph, room_h) };
            let _ = f.list().blit_scaled(ImageId(id), Rect::new(c.x + (c.w - dw) / 2, top + (room_h - dh) / 2, dw, dh), 12, 255);
        }
        if sh.review {
            let third = (row.w - 2 * gap) / 3;
            self.keys = [Rect::new(row.x + 2 * (third + gap), row.y, third, row.h), Rect::new(row.x, row.y, third, row.h), Rect::new(row.x + third + gap, row.y, third, row.h)];
            let text = if sh.saved.is_empty() { format!("Photo {} of {}", sh.index, sh.count) } else { sh.saved.clone() };
            f.text(c.x, status_y, FaceId::Title, Ink::Dim, &text);
            f.button(self.keys[1], Tone::Control, "Previous", self.pressed == Some(1));
            f.button(self.keys[2], Tone::Control, "Next", self.pressed == Some(2));
            f.button(self.keys[0], Tone::Accent, "Done", self.pressed == Some(0));
        } else {
            let photos_w = row.w * 3 / 10;
            self.keys = [Rect::new(row.x + photos_w + gap, row.y, row.w - photos_w - gap, row.h), Rect::new(row.x, row.y, photos_w, row.h), Rect::new(0, 0, 0, 0)];
            let text = if !sh.saved.is_empty() {
                sh.saved.clone()
            } else if sh.picture.is_some() {
                format!("{}  (frame {})", sh.status, sh.sequence)
            } else {
                sh.status.clone()
            };
            f.text(c.x, status_y, FaceId::Title, Ink::Dim, &text);
            f.button(self.keys[1], Tone::Control, "Photos", self.pressed == Some(1));
            f.button(self.keys[0], Tone::Accent, "Take photo", self.pressed == Some(0));
        }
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
                    let mut sh = self.shared.borrow_mut();
                    match (sh.review, was.unwrap()) {
                        (false, 0) => {
                            sh.take = true;
                            sh.saved = String::from("Taking the photo...");
                        }
                        (false, 1) => sh.req = Some(Req::Open),
                        (true, 0) => sh.req = Some(Req::Leave),
                        (true, 1) => sh.req = Some(Req::Step(-1)),
                        (true, 2) => sh.req = Some(Req::Step(1)),
                        _ => {}
                    }
                }
                was.is_some()
            }
            Phase::Cancel => self.pressed.take().is_some(),
            _ => false,
        }
    }

    fn back(&mut self) -> bool {
        let mut sh = self.shared.borrow_mut();
        if sh.review {
            sh.req = Some(Req::Leave);
            return true;
        }
        false
    }
}

fn ui_line_height() -> i32 {
    metallium_window::ui::measure(FaceId::Title, "Ag").1
}

/// Develop a whole frame and keep it as `/data/Pictures/IMG_nnnn.bmp` (24-bit, uncompressed: nothing here compresses, and any viewer reads it). The name of the file, or why not.
fn save_photo(packed: &[u8], width: usize, height: usize, params: &Params) -> Result<String, &'static str> {
    let mut bgra: Vec<u8> = alloc::vec![0u8; width * height * 4];
    if !develop(packed, width, height, params, &mut bgra) {
        return Err("Could not develop the frame");
    }
    let _ = fs::create_dir(photos::DIR);
    let path = photos::next_path();
    let mut file = fs::File::create(&path).map_err(|_| "Could not create the file")?;
    let row = width * 3;
    let pad = (4 - row % 4) % 4;
    let size = 54 + (row + pad) * height;
    let mut head = [0u8; 54];
    head[0] = b'B';
    head[1] = b'M';
    head[2..6].copy_from_slice(&(size as u32).to_le_bytes());
    head[10..14].copy_from_slice(&54u32.to_le_bytes());
    head[14..18].copy_from_slice(&40u32.to_le_bytes());
    head[18..22].copy_from_slice(&(width as i32).to_le_bytes());
    head[22..26].copy_from_slice(&(height as i32).to_le_bytes()); // positive: the rows run bottom to top
    head[26..28].copy_from_slice(&1u16.to_le_bytes());
    head[28..30].copy_from_slice(&24u16.to_le_bytes());
    head[34..38].copy_from_slice(&(((row + pad) * height) as u32).to_le_bytes());
    file.write_all(&head).map_err(|_| "Could not write the file")?;
    let mut line: Vec<u8> = alloc::vec![0u8; row + pad];
    for y in (0..height).rev() {
        for x in 0..width {
            let s = (y * width + x) * 4;
            line[x * 3..x * 3 + 3].copy_from_slice(&bgra[s..s + 3]);
        }
        file.write_all(&line).map_err(|_| "Could not write the file")?;
    }
    let _ = fs::sync();
    Ok(path)
}

/// Automatic exposure and white balance in software, one step a frame: the picture's average brightness is moved toward a mid value by a common gain (8x to start, up to 64x),
/// and red and blue are moved until the three channel averages agree (grey world), within limits.
fn follow(pixels: &[u32], g: Gains) -> Gains {
    let (mut r, mut gr, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for &p in pixels.iter().step_by(5) {
        r += (p >> 16 & 0xFF) as u64;
        gr += (p >> 8 & 0xFF) as u64;
        b += (p & 0xFF) as u64;
        n += 1;
    }
    if n == 0 {
        return g;
    }
    let (r, gr, b) = ((r / n).max(1), (gr / n).max(1), (b / n).max(1));
    let luma = (r + gr + b) / 3;
    // brightness: toward 100 (of 255), at most 12 % a frame
    let step = (100 * 256 / luma.max(1)).clamp(228, 288);
    let green = (g.green as u64 * step / 256).clamp(256, 64 * 256) as u32;
    // white balance: red and blue toward the green average, at most 6 % a frame, within 0.5x and 4x of green
    let toward = |c: u32, mean: u64| -> u32 {
        let f = (gr * 256 / mean).clamp(241, 271);
        ((c as u64 * f / 256) as u32).clamp(green / 2, green * 4)
    };
    Gains { red: toward(g.red.max(256), r), green, blue: toward(g.blue.max(256), b) }
}

/// Open the camera while the window shows, take frames, show them.
async fn pump(media: Media, win: AppWindow, shared: Rc<RefCell<Shared>>) {
    let mut camera = None;
    let mut pixels: Vec<u32> = Vec::new();
    let mut saved_at = 0u64;
    // (the sensor's black level is 64 of 1023; the exposure and the white balance are followed in software from the viewfinder's own picture: see `follow`)
    let mut params = Params { bayer: Bayer::Rggb, black: 64, gains: Gains { red: 2048, green: 2048, blue: 2048 }, ccm: Ccm::IMX519, tone: IspTone::Imx519 };
    let say = |s: &str| {
        shared.borrow_mut().status = String::from(s);
        win.invalidate();
    };
    loop {
        if !win.is_shown() {
            if camera.take().is_some() {
                shared.borrow_mut().picture = None; // (the window's picture stays; it is just not shown as current)
            }
            async_rt::sleep(20).await;
            continue;
        }
        // the photo viewer: the camera is closed meanwhile (it goes off), and comes back when the user leaves
        let req = shared.borrow_mut().req.take();
        if let Some(req) = req {
            let mut sh = shared.borrow_mut();
            match req {
                Req::Open => {
                    sh.count = photos::list().len() as u32;
                    if sh.count == 0 {
                        sh.saved = String::from("No photos yet");
                        saved_at = metallium_programs::ticks();
                    } else {
                        sh.review = true;
                        sh.index = sh.count;
                        sh.review_pic = None;
                    }
                }
                Req::Step(d) if sh.review && sh.count > 0 => {
                    sh.index = (sh.index as i64 - 1 + d as i64).rem_euclid(sh.count as i64) as u32 + 1;
                    sh.review_pic = None;
                }
                Req::Leave => {
                    sh.review = false;
                    sh.saved.clear();
                }
                _ => {}
            }
            let (review, index, need) = (sh.review, sh.index, sh.review && sh.review_pic.is_none());
            drop(sh);
            if review && need {
                camera = None;
                match photos::list().get(index as usize - 1).and_then(|n| photos::load_small(&photos::path(n))) {
                    Some((w, h, px)) => {
                        if let (Some(window), Some(windows)) = (win.window(), connect()) {
                            if windows.upload_image(window, REVIEW_ID, w as i32, h as i32, &px).is_ok() {
                                shared.borrow_mut().review_pic = Some((w as i32, h as i32));
                            }
                        }
                    }
                    None => shared.borrow_mut().saved = String::from("Could not read the photo"),
                }
            }
            win.invalidate();
        }
        if shared.borrow().review {
            camera = None;
            async_rt::sleep(5).await;
            continue;
        }
        if camera.is_none() {
            match media.camera() {
                Ok(c) => {
                    pixels = alloc::vec![0u32; c.width() / 2 / STEP * (c.height() / 2 / STEP)];
                    shared.borrow_mut().shown = 0;
                    camera = Some(c);
                }
                Err(e) => {
                    say(match e {
                        CameraError::NoCamera => "No camera on this phone",
                        CameraError::Busy => "The camera is in use by another app",
                        CameraError::Hardware => "The camera did not start",
                        _ => "Can't reach the camera",
                    });
                    async_rt::sleep(100).await;
                    continue;
                }
            }
        }
        {
            let mut sh = shared.borrow_mut();
            if !sh.saved.is_empty() && !sh.take && metallium_programs::ticks().wrapping_sub(saved_at) > 400 {
                sh.saved.clear();
            }
        }
        let Some(c) = camera.as_ref() else { continue };
        let lost = match c.next() {
            Ok(frame) => {
                let made = develop_quads(frame.data(), c.width(), c.height(), &params, STEP, &mut pixels);
                let seq = frame.sequence;
                if made.is_some() {
                    params.gains = follow(&pixels, params.gains);
                }
                if core::mem::take(&mut shared.borrow_mut().take) {
                    let result = save_photo(frame.data(), c.width(), c.height(), &params);
                    shared.borrow_mut().saved = match result {
                        Ok(path) => format!("Saved {path}"),
                        Err(why) => String::from(why),
                    };
                    win.invalidate();
                    saved_at = metallium_programs::ticks();
                }
                drop(frame);
                if let (Some((w, h)), Some(window), Some(windows)) = (made, win.window(), connect()) {
                    if windows.upload_image(window, PICTURE_ID, w as i32, h as i32, &pixels).is_ok() {
                        let mut s = shared.borrow_mut();
                        s.picture = Some((w as i32, h as i32));
                        s.sequence = seq;
                        s.shown += 1;
                        s.status = String::from("Viewfinder");
                        drop(s);
                        win.invalidate();
                    }
                }
                None
            }
            Err(e) => Some(e),
        };
        if let Some(e) = lost {
            camera = None;
            say(if e == CameraError::Hardware { "The camera stopped" } else { "Lost the camera" });
            async_rt::sleep(50).await;
        }
        async_rt::sleep(3).await;
    }
}

#[derive(Default)]
struct CameraApp {
    win: Option<AppWindow>,
}

impl UIAbility for CameraApp {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[camera] started");
        let shared = Rc::new(RefCell::new(Shared { status: String::from("Starting the camera..."), ..Shared::default() }));
        let win = app::open(ctx, "Camera", CameraView { shared: shared.clone(), keys: [Rect::new(0, 0, 0, 0); 3], pressed: None });
        let (media, w) = (ctx.media(), win.clone());
        ctx.spawn(async move { pump(media, w, shared).await });
        self.win = Some(win);
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        println!("[camera] in front");
    }
    fn on_background(&mut self, _ctx: &AppContext) {
        println!("[camera] left the screen");
    }
}

metallium_app!(CameraApp);
