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
use metallium_camera::{band_plane_len, denoise, develop, develop_band_turned, develop_quads, Bayer, Ccm, Gains, Params, Shading, Tone as IspTone};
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

/// Turn a `w` x `h` picture a quarter turn clockwise (the result is `h` wide and `w` high). The sensor sits in the phone with its long side along the phone's short side, so what it sees is
/// sideways to a phone held upright.
fn rotate_cw(src: &[u32], w: usize, h: usize, dst: &mut Vec<u32>) {
    dst.clear();
    dst.resize(w * h, 0);
    for y in 0..h {
        for x in 0..w {
            dst[x * h + (h - 1 - y)] = src[y * w + x];
        }
    }
}

/// Develop a whole frame and keep it as `/data/Pictures/IMG_nnnn.bmp` (24-bit, uncompressed: nothing here compresses, and any viewer reads it). The name of the file, or why not.
fn save_photo(packed: &[u8], width: usize, height: usize, params: &Params, noise: u32) -> Result<String, &'static str> {
    // (a full frame is big, so there is one copy of it: the developed pixels as words, bytes b, g, r, a)
    let mut words: Vec<u32> = alloc::vec![0u32; width * height];
    // SAFETY: the same memory seen as bytes: a u32 slice is aligned for u8 and the length is four times as many.
    let bytes = unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr() as *mut u8, width * height * 4) };
    if !develop(packed, width, height, params, bytes) {
        return Err("Could not develop the frame");
    }
    let mut rows: Vec<u32> = alloc::vec![0u32; 3 * width];
    denoise(&mut words, &mut rows, width, height, noise);
    // the file is the picture turned a quarter turn clockwise: `height` wide and `width` high
    let (src_w, src_h) = (width, height);
    let (width, height) = (src_h, src_w);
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
            // (row y of the turned picture is column y of the original, read from its bottom up)
            let p = words[(src_h - 1 - x) * src_w + y].to_le_bytes();
            line[x * 3..x * 3 + 3].copy_from_slice(&p[..3]);
        }
        file.write_all(&line).map_err(|_| "Could not write the file")?;
    }
    let _ = fs::sync();
    Ok(path)
}

/// Develop a still picture of any size (packed RAW10, `width` x `height`) and keep it as the next `IMG_nnnn.bmp`, turned a quarter turn clockwise and denoised: a band of source columns at a time,
/// since a picture of several megapixels does not fit the heap whole. The name of the file, or why not.
fn save_still(packed: &[u8], width: usize, height: usize, params: &Params, noise: u32) -> Result<String, &'static str> {
    const BAND: usize = 32;
    const WORKERS: usize = 3;
    let (tw, th) = (height, width); // the turned picture's size
    // the camera's memory is not cached: reading it column by column is slow, so the frame is copied once into the heap (one sequential pass)
    let tcp = metallium_programs::ticks();
    let mut copy: Vec<u8> = Vec::new();
    let packed: &[u8] = if copy.try_reserve_exact(packed.len()).is_ok() {
        copy.extend_from_slice(packed);
        &copy
    } else {
        packed
    };
    println!("[camera] save: the frame copied in {} ticks (in the heap: {})", metallium_programs::ticks() - tcp, core::ptr::eq(packed.as_ptr(), copy.as_ptr()));
    let _ = fs::create_dir(photos::DIR);
    let path = photos::next_path();
    let mut file = fs::File::create(&path).map_err(|_| "Could not create the file")?;
    println!("[camera] save: {path} created");
    let row = tw * 3;
    let pad = (4 - row % 4) % 4;
    let size = 54 + (row + pad) * th;
    let mut head = [0u8; 54];
    head[0] = b'B';
    head[1] = b'M';
    head[2..6].copy_from_slice(&(size as u32).to_le_bytes());
    head[10..14].copy_from_slice(&54u32.to_le_bytes());
    head[14..18].copy_from_slice(&40u32.to_le_bytes());
    head[18..22].copy_from_slice(&(tw as i32).to_le_bytes());
    head[22..26].copy_from_slice(&(th as i32).to_le_bytes()); // positive: the rows run bottom to top
    head[26..28].copy_from_slice(&1u16.to_le_bytes());
    head[28..30].copy_from_slice(&24u16.to_le_bytes());
    head[34..38].copy_from_slice(&(((row + pad) * th) as u32).to_le_bytes());
    file.write_all(&head).map_err(|_| "Could not write the file")?;
    // a thumbnail on the way, one pixel in twelve each way
    const THUMB_STEP: usize = 12;
    let (thw, thh) = (tw / THUMB_STEP, th / THUMB_STEP);
    let mut thumb: Vec<u32> = alloc::vec![0u32; thw * thh];
    let (mut t_dev, mut t_wr) = (0u64, 0u64);
    // (the file system answers each write with a fixed cost, so rows go out in big pieces)
    const CHUNK: usize = 256 * 1024;
    let mut chunk: Vec<u8> = Vec::with_capacity(CHUNK + row + pad);
    // several bands are developed at once, one thread each (the phone has four fast cores); the bands come back in order and are written in order
    struct Work {
        plane: Vec<u16>,
        rows_t: Vec<[i32; 4]>,
        ext: Vec<u32>,
        scratch: Vec<u32>,
        bytes: Vec<u8>,
        ok: bool,
    }
    let mut works: Vec<Work> = (0..WORKERS)
        .map(|_| Work {
            plane: alloc::vec![0u16; band_plane_len(BAND + 2, height)],
            rows_t: alloc::vec![[0i32; 4]; height],
            ext: alloc::vec![0u32; (BAND + 2) * tw],
            scratch: alloc::vec![0u32; 3 * tw],
            bytes: alloc::vec![0u8; BAND * (row + pad)],
            ok: true,
        })
        .collect();
    let mut end = th;
    while end > 0 {
        // up to WORKERS bands (from the file's start: the last rows of the turned picture first), each with one more row each side for the denoise to look at
        let mut bands: Vec<(usize, usize)> = Vec::new();
        let mut e = end;
        while e > 0 && bands.len() < WORKERS {
            let st = e.saturating_sub(BAND);
            bands.push((st, e));
            e = st;
        }
        let ta = metallium_programs::ticks();
        let used = bands.len();
        thread::scope(|sc| {
            for (w, &(start, bend)) in works.iter_mut().zip(bands.iter()) {
                sc.spawn(move || {
                    let (x0, x1) = (start.saturating_sub(1), (bend + 1).min(th));
                    let n = x1 - x0;
                    w.ok = develop_band_turned(packed, width, height, params, x0, x1, &mut w.plane, &mut w.rows_t, &mut w.ext);
                    if !w.ok {
                        return;
                    }
                    denoise(&mut w.ext[..n * tw], &mut w.scratch, tw, n, noise);
                    let mut at = 0;
                    for r in (start..bend).rev() {
                        for (x, p) in w.ext[(r - x0) * tw..(r - x0 + 1) * tw].iter().enumerate() {
                            let p = p.to_le_bytes();
                            w.bytes[at + x * 3..at + x * 3 + 3].copy_from_slice(&p[..3]);
                        }
                        for b in &mut w.bytes[at + row..at + row + pad] {
                            *b = 0;
                        }
                        at += row + pad;
                    }
                });
            }
        });
        t_dev += metallium_programs::ticks() - ta;
        let tb = metallium_programs::ticks();
        for (w, &(start, bend)) in works.iter().zip(bands.iter()).take(used) {
            if !w.ok {
                return Err("Could not develop the picture");
            }
            let x0 = start.saturating_sub(1);
            for r in (start..bend).rev() {
                if r % THUMB_STEP == 0 && r / THUMB_STEP < thh {
                    for tx in 0..thw {
                        thumb[r / THUMB_STEP * thw + tx] = w.ext[(r - x0) * tw + tx * THUMB_STEP];
                    }
                }
            }
            chunk.extend_from_slice(&w.bytes[..(bend - start) * (row + pad)]);
            if chunk.len() >= CHUNK {
                file.write_all(&chunk).map_err(|_| "Could not write the file")?;
                chunk.clear();
            }
        }
        t_wr += metallium_programs::ticks() - tb;
        end = e;
    }
    if !chunk.is_empty() {
        file.write_all(&chunk).map_err(|_| "Could not write the file")?;
    }
    let tc = metallium_programs::ticks();
    let _ = photos::write_bmp(&photos::thumb_path(&path), thw, thh, &thumb);
    let _ = fs::sync();
    println!("[camera] save: developing {t_dev} ticks, writing rows {t_wr}, thumbnail and sync {}", metallium_programs::ticks() - tc);
    Ok(path)
}

/// Automatic exposure and white balance, one step a frame. What the picture is to be is the average brightness moved toward a mid value (at most 12 % a frame); the change is spent first on
/// the sensor's exposure time (up to 4000 lines, a frame of some 40 ms: the camera service lengthens the sensor's frame for it), then its analogue gain (to 16x), then a software gain, and taken back in the opposite order. White balance: red and blue move toward the green average.
struct Ae {
    /// Exposure lines, analogue gain (Q8, 256 = 1x) and software gain (Q8) as of now; red and blue against green (Q8).
    exp: u32,
    analog: u32,
    soft: u32,
    red: u32,
    blue: u32,
}

impl Ae {
    const EXP_MAX: u32 = 4000;
    const START: Ae = Ae { exp: 400, analog: 256, soft: 256, red: 491, blue: 440 }; // (the gains of 4500 K light)

    /// About how much noise the picture has, as a brightness step (0 to 255): more the more gain the scene needed.
    fn noise(&self) -> u32 {
        14 + (self.analog * self.soft / 256 / 256).min(40)
    }

    fn gains(&self) -> Gains {
        // (the exposure and the analogue gain are in the sensor already: the software gain is what is left)
        Gains { red: self.soft * self.red / 256, green: self.soft, blue: self.soft * self.blue / 256 }
    }

    /// The sensor's gain code for the analogue gain: gain = 1024 / (1024 - code).
    fn gain_code(&self) -> u32 {
        (1024 - 1024 * 256 / self.analog.clamp(256, 4096)).min(960)
    }

    /// One step from the viewfinder's picture; true if the sensor's exposure or analogue gain changed.
    fn follow(&mut self, pixels: &[u32]) -> bool {
        let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
        for &p in pixels.iter().step_by(5) {
            r += (p >> 16 & 0xFF) as u64;
            g += (p >> 8 & 0xFF) as u64;
            b += (p & 0xFF) as u64;
            n += 1;
        }
        if n == 0 {
            return false;
        }
        let (r, g, b) = ((r / n).max(1), (g / n).max(1), (b / n).max(1));
        let luma = (r + g + b) / 3;
        let step = (100 * 256 / luma.max(1)).clamp(228, 288);
        // the total light gain in lines x Q8 x Q8, moved by the step, then shared out again
        let want = self.exp as u64 * self.analog as u64 * self.soft as u64 * step / 256;
        let exp = (want / 65536).clamp(1, Self::EXP_MAX as u64);
        let rest = want / exp; // Q16 of analogue x software
        let analog = (rest / 256).clamp(256, 16 * 256);
        let soft = (rest / analog).clamp(256, 16 * 256);
        let changed = exp as u32 != self.exp || self.analog != analog as u32;
        self.exp = exp as u32;
        self.analog = analog as u32;
        self.soft = soft as u32;
        // white balance, at most 6 % a frame, within 0.5x and 4x of green
        let toward = |c: u32, mean: u64| ((c as u64 * (g * 256 / mean).clamp(241, 271) / 256) as u32).clamp(128, 1024);
        self.red = toward(self.red, r);
        self.blue = toward(self.blue, b);
        // only gains some real light can need (a dark scene's noise asks for others)
        (self.red, self.blue) = Gains::on_locus(self.red, self.blue);
        changed
    }
}

/// Temporal noise reduction for the viewfinder: each pixel channel is averaged with the one of the previous picture where they are close (a still scene gets half the noise), and taken
/// as it is where they differ much (something moved, or the exposure changed).
fn smooth(now: &mut [u32], before: &mut Vec<u32>) {
    if before.len() == now.len() {
        for (n, b) in now.iter_mut().zip(before.iter()) {
            let mut out = 0u32;
            for sh in [16u32, 8, 0] {
                let (x, y) = ((*n >> sh & 0xFF) as i32, (*b >> sh & 0xFF) as i32);
                let v = if (x - y).abs() < 28 { (x + y) / 2 } else { x };
                out |= (v as u32) << sh;
            }
            *n = out;
        }
    }
    before.clear();
    before.extend_from_slice(now);
}

/// Open the camera while the window shows, take frames, show them.
/// How sharp the middle of the viewfinder picture is: the sum of the green channel's steps between neighbours, over the mean brightness (so a change of exposure does not look like a change of focus).
fn sharpness(pixels: &[u32], w: usize, h: usize) -> u64 {
    let (x0, x1, y0, y1) = (w / 4, w * 3 / 4, h / 4, h * 3 / 4);
    let (mut grad, mut sum, mut n) = (0u64, 0u64, 0u64);
    for y in y0..y1.saturating_sub(1) {
        for x in x0..x1.saturating_sub(1) {
            let g = (pixels[y * w + x] >> 8 & 0xFF) as i32;
            let gx = (pixels[y * w + x + 1] >> 8 & 0xFF) as i32;
            let gy = (pixels[(y + 1) * w + x] >> 8 & 0xFF) as i32;
            grad += ((g - gx).abs() + (g - gy).abs()) as u64;
            sum += g as u64;
            n += 1;
        }
    }
    let mean = sum / n.max(1);
    if mean < 6 {
        return 0; // (a black picture: only noise to measure)
    }
    grad * 100_000 / (mean + 8) / n.max(1)
}

/// Contrast autofocus: the lens goes through a coarse row of positions, then a fine one around the best, and stays at the sharpest. Afterwards it watches the sharpness and starts again if the picture
/// has lost half of it (another scene). The lens motor's position is 0..=2047.
struct Af {
    list: Vec<u32>,
    i: usize,
    skip: u32,
    acc: u64,
    n: u32,
    scores: Vec<(u32, u64)>,
    fine: bool,
    locked: Option<u64>,
    watch: u32,
    cur: u64,
}

impl Af {
    fn idle() -> Af {
        Af { list: Vec::new(), i: 0, skip: 0, acc: 0, n: 0, scores: Vec::new(), fine: false, locked: None, watch: 0, cur: 0 }
    }
    fn begin(&mut self, c: &metallium_programs::media::Camera) {
        self.list = alloc::vec![0, 256, 512, 768, 1024, 1280, 1536, 2047];
        self.i = 0;
        self.skip = 3;
        self.acc = 0;
        self.n = 0;
        self.scores.clear();
        self.fine = false;
        self.locked = None;
        self.watch = 0;
        self.cur = 0;
        let ok = c.set_focus(self.list[0]);
        println!("[camera] focus: sweep starts (lens motor answers: {ok})");
    }
    /// Whether a sweep is under way (the shutter waits for it: a photo taken mid-sweep is out of focus).
    fn busy(&self) -> bool {
        self.i < self.list.len()
    }
    fn frame(&mut self, c: &metallium_programs::media::Camera, score: u64) {
        if self.i >= self.list.len() {
            if let Some(r) = self.locked {
                self.watch += 1;
                self.cur += score;
                if self.watch == 15 {
                    let avg = self.cur / 15;
                    self.watch = 0;
                    self.cur = 0;
                    if avg * 2 < r {
                        println!("[camera] focus: sharpness fell from {r} to {avg}, sweeping again");
                        self.begin(c);
                    }
                }
            }
            return;
        }
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        self.acc += score;
        self.n += 1;
        if self.n < 2 {
            return;
        }
        let pos = self.list[self.i];
        let sc = self.acc / self.n as u64;
        println!("[camera] focus: position {pos} sharpness {sc}");
        self.scores.push((pos, sc));
        self.acc = 0;
        self.n = 0;
        self.i += 1;
        if self.i < self.list.len() {
            c.set_focus(self.list[self.i]);
            self.skip = 2;
            return;
        }
        let best = *self.scores.iter().max_by_key(|e| e.1).unwrap();
        if !self.fine {
            self.fine = true;
            self.list = [best.0.saturating_sub(128), best.0.saturating_sub(64), (best.0 + 64).min(2047), (best.0 + 128).min(2047)].into_iter().filter(|p| *p != best.0).collect();
            self.list.dedup();
            self.i = 0;
            c.set_focus(self.list[0]);
            self.skip = 2;
        } else {
            c.set_focus(best.0);
            self.locked = Some(best.1);
            println!("[camera] focus: locked at {} (sharpness {})", best.0, best.1);
        }
    }
}

async fn pump(media: Media, win: AppWindow, shared: Rc<RefCell<Shared>>) {
    let mut camera = None;
    let mut pixels: Vec<u32> = Vec::new();
    let mut saved_at = 0u64;
    let clock0 = metallium_programs::time::Instant::now();
    let us = || clock0.elapsed().as_micros() as u64;
    let mut fcopy: Vec<u8> = Vec::new();
    let mut prof = [0u64; 6];
    let mut af = Af::idle();
    // (the sensor's black level is 64 of 1023; the exposure and the white balance are followed in software from the viewfinder's own picture: see `follow`)
    let mut ae = Ae::START;
    let mut before: Vec<u32> = Vec::new();
    let mut upright: Vec<u32> = Vec::new();
    let mut scratch: Vec<u32> = Vec::new();
    let mut params = Params { bayer: Bayer::Rggb, black: 64, gains: Ae::START.gains(), ccm: Ccm::IMX519, tone: IspTone::Imx519, shading: Shading::imx519_720p(4500) };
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
                    let ok = c.set_exposure(ae.exp, ae.gain_code());
                    if !ok {
                        println!("[camera] the camera service refused the exposure");
                    }
                    af.begin(&c);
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
        let lost = match {
            let t_n0 = us();
            let n = c.next();
            prof[4] += us() - t_n0;
            n
        } {
            Ok(frame) => {
                // the camera's memory is not cached: the frame is copied once, in order, into the heap, and developed from there
                let t_a = us();
                fcopy.clear();
                fcopy.extend_from_slice(frame.data());
                let t_b = us();
                let made = develop_quads(&fcopy, c.width(), c.height(), &params, STEP, &mut pixels);
                let t_c = us();
                let seq = frame.sequence;
                if let Some((w, h)) = made {
                    af.frame(c, sharpness(&pixels, w, h));
                }
                if let Some((w, h)) = made {
                    scratch.resize(3 * w, 0);
                    denoise(&mut pixels, &mut scratch, w, h, ae.noise());
                    smooth(&mut pixels, &mut before);
                }
                let t_d = us();
                prof = [prof[0] + (t_b - t_a), prof[1] + (t_c - t_b), prof[2] + (t_d - t_c), prof[3] + 1, prof[4], prof[5]];
                if made.is_some() && seq % 15 == 0 {
                    println!("[camera] frame cost (average over {} frames, microseconds): copy {}, develop {}, denoise and smooth {}, waiting for the frame {}, rotate and upload {}", prof[3], prof[0] / prof[3].max(1), prof[1] / prof[3].max(1), prof[2] / prof[3].max(1), prof[4] / prof[3].max(1), prof[5] / prof[3].max(1));
                    prof = [0; 6];
                    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
                    for &p in pixels.iter().step_by(7) {
                        r += (p >> 16 & 0xFF) as u64;
                        g += (p >> 8 & 0xFF) as u64;
                        b += (p & 0xFF) as u64;
                        n += 1;
                    }
                    let n = n.max(1);
                    // what the sensor itself gives, before any development: the mean and the largest of every 37th group's four pixels (the top 8 bits of 10, so x4)
                    let (mut sum, mut cnt, mut top) = (0u64, 0u64, 0u32);
                    for g in frame.data().chunks_exact(5).step_by(37) {
                        for &v in &g[..4] {
                            sum += v as u64 * 4;
                            cnt += 1;
                            top = top.max(v as u32 * 4);
                        }
                    }
                    println!("[camera] raw: at {} ticks, frame {seq}, mean {} of 1023, largest {top}, exposure {} lines analogue {}", metallium_programs::ticks(), sum / cnt.max(1), ae.exp, ae.analog);
                    println!("[camera] ae: exposure {} lines, analogue {}/256, software {}/256, white balance red {} blue {}; picture mean r {} g {} b {}", ae.exp, ae.analog, ae.soft, ae.red, ae.blue, r / n, g / n, b / n);
                }
                if made.is_some() && ae.follow(&pixels) {
                    c.set_exposure(ae.exp, ae.gain_code());
                }
                if made.is_some() {
                    params.gains = ae.gains();
                    // (the colour matrix follows the light the white balance found)
                    params.ccm = Ccm::for_gains(params.gains);
                    params.shading = Shading::imx519_720p(Ccm::cct_of(params.gains));
                }
                if !af.busy() && core::mem::take(&mut shared.borrow_mut().take) {
                    // a still of the sensor's binned 5 megapixel mode if it will give one, else the viewfinder's frame
                    // (say so first: the picture takes a few seconds, and the window is not drawn meanwhile)
                    shared.borrow_mut().saved = String::from("Saving the photo...");
                    saved_at = metallium_programs::ticks();
                    win.invalidate();
                    async_rt::sleep(3).await;
                    let t0 = metallium_programs::ticks();
                    let result = match c.still(ae.exp, ae.gain_code()) {
                        Some(still) => {
                            println!("[camera] still captured after {} ticks", metallium_programs::ticks() - t0);
                            let r = save_still(still.data(), still.width, still.height, &params, ae.noise());
                            println!("[camera] still saved after {} ticks in all", metallium_programs::ticks() - t0);
                            r
                        }
                        None => {
                            println!("[camera] no still picture from the camera: saving the viewfinder frame");
                            save_photo(frame.data(), c.width(), c.height(), &params, ae.noise())
                        }
                    };
                    shared.borrow_mut().saved = match result {
                        Ok(path) => format!("Saved {path}"),
                        Err(why) => String::from(why),
                    };
                    win.invalidate();
                    saved_at = metallium_programs::ticks();
                }
                drop(frame);
                if let (Some((w, h)), Some(window), Some(windows)) = (made, win.window(), connect()) {
                    let t_u0 = us();
                    rotate_cw(&pixels, w, h, &mut upright);
                    let up_ok = windows.upload_image(window, PICTURE_ID, h as i32, w as i32, &upright).is_ok();
                    prof[5] += us() - t_u0;
                    if up_ok {
                        let mut s = shared.borrow_mut();
                        s.picture = Some((h as i32, w as i32));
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
