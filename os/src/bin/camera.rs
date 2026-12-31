#![no_std]
#![no_main]
// Camera: a viewfinder on the window service. It opens the camera (`ctx.media().camera()`, `permission = camera`) while it is in front, takes a frame every few ticks, builds a small
// picture from it with the camera stack's software image steps (`metallium_camera::develop_quads`), gives the window that picture (`upload_image`) and draws it scaled to the screen.
// Left to the background it closes the camera, so another program can have it. The frames are the rear sensor's (or, on a build without the sensor link, the receiver's test pattern).
extern crate alloc;
#[path = "../photos.rs"]
mod photos;
use metallium_programs::permissions::{self as perm, Answer, Permission};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_camera::{band_plane_len, denoise, sharpen, smooth_chroma, develop, develop_band_turned, develop_quads, Gains, Params, Shading, Tone as IspTone, Tuning, TUNING_WORDS};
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
    /// Where the viewfinder's surface shows (set by the view as it lays itself out; the frame loop shows each picture there).
    vf_dest: Option<Rect>,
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
        let mut sh = self.shared.borrow_mut();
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
            let at = Rect::new(c.x + (c.w - dw) / 2, top + (room_h - dh) / 2, dw, dh);
            if sh.review {
                let _ = f.list().blit_scaled(ImageId(id), at, 12, 255);
            } else {
                // (the live picture is the window's surface, shown here by the frame loop: nothing drawn over it)
                sh.vf_dest = Some(at);
                f.see_through(at);
            }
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
fn rotate_cw(src: &[u32], w: usize, h: usize, dst: &mut [u32]) {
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
    let mut file = fs::File::create(&path).map_err(|e| {
        let n = fs::read_dir("/data/Pictures").map(|v| v.len()).ok();
        let first = photos::list().first().map(|f| fs::File::open(&photos::path(f)).is_ok());
        println!("[camera] save: creating {path} failed: {e:?}; space {:?}; {n:?} entries in /data/Pictures; can open the first photo: {first:?}", fs::space());
        "Could not create the file"
    })?;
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
    // rows of border round a band for the stages that look at neighbours: the denoise 1, the colour smoothing 6, the sharpening 1
    const BORD: usize = 8;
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
    let mut file = fs::File::create(&path).map_err(|e| {
        let n = fs::read_dir("/data/Pictures").map(|v| v.len()).ok();
        let first = photos::list().first().map(|f| fs::File::open(&photos::path(f)).is_ok());
        println!("[camera] save: creating {path} failed: {e:?}; space {:?}; {n:?} entries in /data/Pictures; can open the first photo: {first:?}", fs::space());
        "Could not create the file"
    })?;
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
    // (a 1:1 crop of the middle of the picture for the debug log)
    const CROP: usize = 192;
    // (the debug crop: the middle, or `METALLIUM_CAMERA_CROP=x,y` for the top left corner of another place, in the picture as saved)
    let (crop_x, crop_y) = option_env!("METALLIUM_CAMERA_CROP")
        .and_then(|v| v.split_once(','))
        .and_then(|(x, y)| Some((x.trim().parse::<usize>().ok()?.min(tw - CROP), y.trim().parse::<usize>().ok()?.min(th - CROP))))
        .unwrap_or(((tw - CROP) / 2, (th - CROP) / 2));
    let mut crop: Vec<u32> = alloc::vec![0u32; CROP * CROP];
    // (the file system answers each write with a fixed cost, so rows go out in big pieces)
    const CHUNK: usize = 256 * 1024;
    let mut chunk: Vec<u8> = Vec::with_capacity(CHUNK + row + pad);
    // several bands are developed at once, one thread each (the phone has four fast cores); the bands come back in order and are written in order
    struct Work {
        plane: Vec<u16>,
        rows_t: Vec<[i32; 4]>,
        ext: Vec<u32>,
        planes: Vec<i16>,
        scratch: Vec<u32>,
        bytes: Vec<u8>,
        ok: bool,
    }
    let mut works: Vec<Work> = (0..WORKERS)
        .map(|_| Work {
            plane: alloc::vec![0u16; band_plane_len(BAND + 2 * BORD, height)],
            rows_t: alloc::vec![[0i32; 4]; height],
            ext: alloc::vec![0u32; (BAND + 2 * BORD) * tw],
            planes: alloc::vec![0i16; 3 * (BAND + 2 * BORD) * tw],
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
                    let (x0, x1) = (start.saturating_sub(BORD), (bend + BORD).min(th));
                    let n = x1 - x0;
                    w.ok = develop_band_turned(packed, width, height, params, x0, x1, &mut w.plane, &mut w.rows_t, &mut w.ext);
                    if !w.ok {
                        return;
                    }
                    // (a gentler denoise than the viewfinder's, then the unsharp mask: what the denoise smears of the edges comes back; the mask ignores detail below the noise)
                    denoise(&mut w.ext[..n * tw], &mut w.scratch, tw, n, noise * 3 / 4);
                    smooth_chroma(&mut w.ext[..n * tw], &mut w.planes, tw, n, 6, 2, noise as i32 + 20);
                    sharpen(&mut w.ext[..n * tw], &mut w.scratch, tw, n, 400, (noise / 4).max(3));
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
            let x0 = start.saturating_sub(BORD);
            for r in (start..bend).rev() {
                if r >= crop_y && r < crop_y + CROP {
                    crop[(r - crop_y) * CROP..(r - crop_y + 1) * CROP].copy_from_slice(&w.ext[(r - x0) * tw + crop_x..(r - x0) * tw + crop_x + CROP]);
                }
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
    // (a debug build, `METALLIUM_CAMERA_CROP=1`, writes the middle of the picture 1:1 into the log; the log drops lines when many come at once, so each waits a little, as the screenshots' do)
    for (y, line) in crop.chunks(CROP).enumerate().filter(|_| option_env!("METALLIUM_CAMERA_CROP").is_some()) {
        for x0 in (0..CROP).step_by(30) {
            let mut text = String::with_capacity(48 * 6 + 24);
            text.push_str(&format!("[crop] {y} {x0} "));
            for p in &line[x0..(x0 + 30).min(CROP)] {
                text.push_str(&format!("{:06x}", p & 0xFF_FFFF));
            }
            println!("{text}");
            let t = metallium_programs::time::Instant::now();
            while t.elapsed().as_micros() < 5000 {}
        }
    }
    // (and the thumbnail, the whole picture small, to see where the crop lies)
    if option_env!("METALLIUM_CAMERA_CROP").is_some() {
        println!("[thumb] size {thw} {thh}, crop at {crop_x} {crop_y}");
        for (y, line) in thumb.chunks(thw).enumerate() {
            for x0 in (0..thw).step_by(30) {
                let mut text = String::with_capacity(48 * 6 + 24);
                text.push_str(&format!("[thumb] {y} {x0} "));
                for p in &line[x0..(x0 + 30).min(thw)] {
                    text.push_str(&format!("{:06x}", p & 0xFF_FFFF));
                }
                println!("{text}");
                let t = metallium_programs::time::Instant::now();
                while t.elapsed().as_micros() < 5000 {}
            }
        }
    }
    let tc = metallium_programs::ticks();
    let _ = photos::write_bmp(&photos::thumb_path(&path), thw, thh, &thumb);
    println!("[camera] save: developing {t_dev} ticks, writing rows {t_wr}, thumbnail and sync {}", metallium_programs::ticks() - tc);
    Ok(path)
}

/// Automatic exposure and white balance, one step a frame. What the picture is to be is the average brightness moved toward a mid value (at most 12 % a frame); the change is spent first on
/// the sensor's exposure time (up to 4000 lines, a frame of some 40 ms: the camera service lengthens the sensor's frame for it), then its analogue gain (to 16x), then a software gain, and taken back in the opposite order. White balance: red and blue move toward the green average.
#[derive(Clone, Copy)]
struct Ae {
    /// Exposure lines, analogue gain (Q8, 256 = 1x) and software gain (Q8) as of now; red and blue against green (Q8).
    exp: u32,
    analog: u32,
    soft: u32,
    red: u32,
    blue: u32,
    /// Frames still to let go by after a change of exposure (the sensor takes a frame or two to apply it, and a picture taken meanwhile would be judged against the old exposure).
    wait: u32,
    /// The light the scene asks for, in lines x Q8 x Q8, up to what a photo can give (`EXP_MAX` lines at 16x and 16x): the viewfinder takes as much of it as its shorter exposure allows,
    /// a photo all of it (so a dim scene that the viewfinder cannot brighten fully still gets the long exposure in the photo).
    light: u64,
    /// The module's tuning (neutral until the camera service has handed over its own).
    tuning: Tuning,
}

impl Ae {
    fn new(tuning: Tuning) -> Ae {
        Ae { exp: tuning.start_exposure, analog: 256, soft: 256, red: tuning.start_red, blue: tuning.start_blue, wait: 0, light: tuning.start_exposure as u64 * 256 * 256, tuning }
    }

    /// About how much noise the picture has, as a brightness step (0 to 255): more the more gain the scene needed.
    fn noise(&self) -> u32 {
        14 + (self.analog * self.soft / 256 / 256).min(40)
    }

    fn gains(&self) -> Gains {
        // (the exposure and the analogue gain are in the sensor already: the software gain is what is left)
        Gains { red: self.soft * self.red / 256, green: self.soft, blue: self.soft * self.blue / 256 }
    }

    /// The analogue gain for the sensor (256 is 1x): the camera service turns it into the sensor's own code.
    fn analog_gain(&self) -> u32 {
        self.analog.clamp(256, 4096)
    }

    /// The scene's light shared out with exposures up to `max` lines: the longest the exposure can be first, then analogue gain, then software gain.
    fn shared_out(&self, max: u32) -> Ae {
        let want = self.light;
        let exp = (want / 65536).clamp(1, max as u64);
        let rest = want / exp;
        let analog = (rest / 256).clamp(256, 16 * 256);
        let soft = (rest / analog).clamp(256, 16 * 256);
        Ae { exp: exp as u32, analog: analog as u32, soft: soft as u32, ..*self }
    }

    /// One step from the viewfinder's picture; true if the sensor's exposure or analogue gain changed.
    fn follow(&mut self, pixels: &[u32]) -> bool {
        if self.wait > 0 {
            self.wait -= 1;
            return false;
        }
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
        // (up to double or half in one go: a change takes effect two frames later, which the wait below covers)
        let step = (100 * 256 / luma.max(1)).clamp(160, 512);
        // the light the scene asks for: what the viewfinder shows, moved by the step; when the viewfinder is at its own limit (it shows less than the scene asks for) the whole shortfall
        // is judged from its picture at once, since no later frame can show more (the picture is tone-mapped, about light to the power 1/2, so the brightness ratio is squared)
        let shown = self.exp as u64 * self.analog as u64 * self.soft as u64;
        let step = if shown < self.light {
            let s = (100 * 256 / luma.max(1)).clamp(160, 1024);
            s * s / 256
        } else {
            step
        };
        self.light = (shown * step / 256).clamp(65536, self.tuning.exposure_max as u64 * 4096 * 4096);
        let view = self.shared_out(self.tuning.preview_exposure_max);
        let changed = view.exp != self.exp || view.analog != self.analog;
        (self.exp, self.analog, self.soft) = (view.exp, view.analog, view.soft);
        if changed && !(228..=288).contains(&step) {
            self.wait = 2; // (a big change: let it show before judging again)
        }
        // white balance, at most 6 % a frame, within 0.5x and 4x of green
        let toward = |c: u32, mean: u64| ((c as u64 * (g * 256 / mean).clamp(241, 271) / 256) as u32).clamp(128, 1024);
        self.red = toward(self.red, r);
        self.blue = toward(self.blue, b);
        // only gains some real light can need (a dark scene's noise asks for others)
        (self.red, self.blue) = self.tuning.on_locus(self.red, self.blue);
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
    center: (u32, u64),
    /// Frames to wait before a sweep may start (the exposure has to settle first: a sweep over a black picture finds nothing).
    retry: u32,
    watch: u32,
    cur: u64,
}

impl Af {
    fn idle() -> Af {
        Af { list: Vec::new(), i: 0, skip: 0, acc: 0, n: 0, scores: Vec::new(), fine: false, locked: None, center: (0, 0), retry: 0, watch: 0, cur: 0 }
    }
    fn begin(&mut self, c: &metallium_programs::media::Camera) {
        self.list = alloc::vec![0, 400, 800, 1200, 1600, 2047];
        self.i = 0;
        self.skip = 2;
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
            if self.locked.is_none() && self.retry > 0 {
                self.retry -= 1;
                if self.retry == 0 && score > 0 {
                    self.begin(c);
                } else if self.retry == 0 {
                    self.retry = 15; // (still dark: look again soon)
                }
                return;
            }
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
        if self.n < 1 {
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
            self.skip = 1;
            return;
        }
        let best = *self.scores.iter().max_by_key(|e| e.1).unwrap();
        if !self.fine && best.1 == 0 {
            println!("[camera] focus: the picture is too dark to focus on, trying again later");
            self.list.clear();
            self.i = 0;
            self.retry = 30;
            return;
        }
        if !self.fine {
            self.fine = true;
            self.center = best;
            self.list = [best.0.saturating_sub(100), (best.0 + 100).min(2047)].into_iter().filter(|p| *p != best.0).collect();
            self.i = 0;
            c.set_focus(self.list[0]);
            self.skip = 1;
            return;
        }
        // the sharpest sample and its two neighbours 100 apart: the top of the parabola through them
        let mid = self.center;
        let mut at = best.0 as i64;
        let (l, r) = (self.scores.iter().find(|e| e.0 == mid.0.saturating_sub(100) && e.0 != mid.0), self.scores.iter().find(|e| e.0 == (mid.0 + 100).min(2047) && e.0 != mid.0));
        if let (Some(l), Some(r)) = (l, r) {
            let (sl, sm, sr) = (l.1 as i64, mid.1 as i64, r.1 as i64);
            let den = sl - 2 * sm + sr;
            if den < 0 {
                at = mid.0 as i64 + (100 * (sl - sr) / (2 * den)).clamp(-100, 100);
            }
        }
        {
            c.set_focus(at as u32);
            self.locked = Some(best.1);
            println!("[camera] focus: locked at {at} (best sample {} sharpness {})", best.0, best.1);
        }
    }
}

/// How fast one core runs: a chain of dependent additions (one cycle each), so iterations a microsecond is about the clock in MHz.
fn core_mhz() -> u64 {
    // 16 dependent additions per round, each one cycle: cycles = 16 * rounds
    const ROUNDS: u64 = 4_000_000;
    let t = metallium_programs::time::Instant::now();
    let mut x = 1u64;
    for _ in 0..ROUNDS {
        // SAFETY: only register arithmetic.
        unsafe {
            core::arch::asm!(
                "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1", "add {x}, {x}, #1",
                x = inout(reg) x, options(nomem, nostack)
            );
        }
    }
    core::hint::black_box(x);
    ROUNDS * 16 / (t.elapsed().as_micros() as u64).max(1)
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
    let mut ae = Ae::new(Tuning::NEUTRAL);
    let mut before: Vec<u32> = Vec::new();
    // (the viewfinder's surface: pixels shared with the window service, shown without being drawn from a list)
    let mut surface: Option<metallium_window::os::Surface> = None;
    let mut scratch: Vec<u32> = Vec::new();
    let mut params = Params { bayer: Tuning::NEUTRAL.bayer, black: Tuning::NEUTRAL.black, gains: ae.gains(), ccm: Tuning::NEUTRAL.ccm_for(4500), tone: IspTone::Sqrt, shading: Shading::NONE };
    // (the tone curve's table is made once and kept: the camera can be opened many times)
    let mut tone: Option<&'static [u8; 1024]> = None;
    let say = |s: &str| {
        shared.borrow_mut().status = String::from(s);
        win.invalidate();
    };
    // the user is asked for the camera once per start (a "no" is asked again at the next start, then not any more); with the camera, for the shared photos folder
    // (where the gallery finds the pictures; without it they stay in the app's own folder). Allowing either starts the app again with it.
    let (mut asked, mut allowed) = (false, false);
    loop {
        // (out of sight, or only a card in recents: the camera goes off until the app is in front again)
        if !win.is_shown() || win.is_in_card() {
            if camera.take().is_some() {
                shared.borrow_mut().picture = None; // (the window's picture stays; it is just not shown as current)
            }
            async_rt::sleep(20).await;
            continue;
        }
        if !allowed {
            let a = if asked { perm::check(Permission::Camera) } else { perm::request(Permission::Camera) };
            asked = true;
            match a {
                Answer::Allowed => {
                    allowed = true;
                    let _ = perm::request(Permission::Photos);
                }
                Answer::Asking => {
                    say("The camera needs your permission");
                    async_rt::sleep(20).await;
                    continue;
                }
                Answer::Refused => {
                    say("The camera is not allowed (Settings, Apps, Camera)");
                    async_rt::sleep(50).await;
                    continue;
                }
            }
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
            if surface.take().is_some() {
                if let (Some(window), Some(windows)) = (win.window(), connect()) {
                    let _ = windows.surface_off(window);
                }
            }
            async_rt::sleep(5).await;
            continue;
        }
        if camera.is_none() {
            match media.camera() {
                Ok(c) => {
                    pixels = alloc::vec![0u32; c.width() / 2 / STEP * (c.height() / 2 / STEP)];
                    shared.borrow_mut().shown = 0;
                    // (the numbers of this board's sensor module, if its camera service has them; the exposure found before is kept across an open)
                    let tuning = Tuning::from_bytes(&c.tuning()[..TUNING_WORDS * 4]).unwrap_or(Tuning::NEUTRAL);
                    if tuning != ae.tuning {
                        ae = Ae::new(tuning);
                        if tone.is_none() {
                            tone = tuning.tone_table().map(|t| &*alloc::boxed::Box::leak(alloc::boxed::Box::new(t)));
                        }
                        let cct = tuning.cct_of(ae.gains());
                        params = Params { bayer: tuning.bayer, black: tuning.black, gains: ae.gains(), ccm: tuning.ccm_for(cct), tone: tone.map_or(IspTone::Sqrt, IspTone::Table), shading: tuning.shading_for(cct) };
                    }
                    let ok = c.set_exposure(ae.exp, ae.analog_gain());
                    if !ok {
                        println!("[camera] the camera service refused the exposure");
                    }
                    {
                        let main_mhz = core_mhz();
                        let worker_mhz = metallium_programs::thread::scope(|sc| sc.spawn(core_mhz).join());
                        println!("[camera] cpu: about {main_mhz} MHz on this task's core, {worker_mhz} MHz on a worker thread");
                    }
                    af = Af::idle();
                    af.retry = 45; // (the sweep starts about 3 seconds in, once the exposure has settled)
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
                    // (a profiling build, `METALLIUM_CAMERA_PROFILE=1`, says where a frame's time goes)
                    if option_env!("METALLIUM_CAMERA_PROFILE").is_some() {
                    println!("[camera] frame cost (average over {} frames, microseconds): copy {}, develop {}, denoise and smooth {}, waiting for the frame {}, rotate and upload {}", prof[3], prof[0] / prof[3].max(1), prof[1] / prof[3].max(1), prof[2] / prof[3].max(1), prof[4] / prof[3].max(1), prof[5] / prof[3].max(1));
                    }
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
                    c.set_exposure(ae.exp, ae.analog_gain());
                }
                if made.is_some() {
                    params.gains = ae.gains();
                    // (the colour matrix follows the light the white balance found)
                    params.ccm = ae.tuning.ccm_for(ae.tuning.cct_of(params.gains));
                    params.shading = ae.tuning.shading_for(ae.tuning.cct_of(params.gains));
                }
                if !af.busy() && core::mem::take(&mut shared.borrow_mut().take) {
                    // a still of the sensor's binned 5 megapixel mode if it will give one, else the viewfinder's frame
                    // (say so first: the picture takes a few seconds, and the window is not drawn meanwhile)
                    shared.borrow_mut().saved = String::from("Saving the photo...");
                    saved_at = metallium_programs::ticks();
                    win.invalidate();
                    async_rt::sleep(3).await;
                    let t0 = metallium_programs::ticks();
                    // (the photo's exposure and gains: the same light as the preview's, with the long exposure the preview gave up for speed)
                    let shot = ae.shared_out(ae.tuning.exposure_max);
                    let preview_gains = params.gains;
                    params.gains = shot.gains();
                    println!("[camera] still: exposure {} lines analogue {}/256 software {}/256 (preview {} lines analogue {} software {})", shot.exp, shot.analog, shot.soft, ae.exp, ae.analog, ae.soft);
                    let result = match c.still(shot.exp, shot.analog_gain()) {
                        Some(still) => {
                            println!("[camera] still captured after {} ticks", metallium_programs::ticks() - t0);
                            let r = save_still(still.data(), still.width, still.height, &params, shot.noise());
                            println!("[camera] still saved after {} ticks in all", metallium_programs::ticks() - t0);
                            r
                        }
                        None => {
                            println!("[camera] no still picture from the camera: saving the viewfinder frame");
                            save_photo(frame.data(), c.width(), c.height(), &params, ae.noise())
                        }
                    };
                    params.gains = preview_gains;
                    shared.borrow_mut().saved = match result {
                        Ok(path) => format!("Saved {path}"),
                        Err(why) => String::from(why),
                    };
                    win.invalidate();
                    saved_at = metallium_programs::ticks();
                    // (the banner is up; now the disk is flushed, which takes seconds for 12 MB)
                    async_rt::sleep(3).await;
                    let t_s = metallium_programs::ticks();
                    let _ = fs::sync();
                    println!("[camera] save: sync {} ticks", metallium_programs::ticks() - t_s);
                    saved_at = metallium_programs::ticks();
                }
                drop(frame);
                if let Some((w, h)) = made {
                    let t_u0 = us();
                    // (upright: `h` wide, `w` high)
                    if surface.as_ref().is_none_or(|s| s.size() != (h as u32, w as u32)) {
                        surface = win.surface((h as u32, w as u32));
                    }
                    let dest = shared.borrow().vf_dest;
                    let up_ok = match surface.as_mut() {
                        Some(s) => {
                            rotate_cw(&pixels, w, h, s.pixels());
                            dest.is_none_or(|d| s.show((d.x, d.y, d.w as u32, d.h as u32), false).is_ok())
                        }
                        None => false,
                    };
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
        async_rt::sleep(1).await;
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
