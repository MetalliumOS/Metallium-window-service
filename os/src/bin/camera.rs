#![no_std]
#![no_main]
// Camera: a viewfinder on the window service. It opens the camera (`ctx.media().camera()`, `permission = camera`) while it is in front, takes a frame every few ticks, builds a small
// picture from it with the camera stack's software image steps (`metallium_camera::develop_quads`), gives the window that picture (`upload_image`) and draws it scaled to the screen.
// Left to the background it closes the camera, so another program can have it. Until the phone's sensor link works the frames are the receiver's test pattern.
extern crate alloc;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_camera::{develop, develop_quads, Bayer, Gains, Params};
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
}

struct CameraView {
    shared: Rc<RefCell<Shared>>,
    /// Where the shutter button is (from the last draw) and whether a finger is on it.
    shutter: Rect,
    pressed: bool,
}

impl View for CameraView {
    fn draw(&mut self, f: &mut Frame) {
        let top = f.title("Camera");
        let c = f.content();
        let sh = self.shared.borrow();
        let line = ui_line_height();
        // the shutter at the bottom, the status line above it, the picture in what is left
        let btn_h = (line * 2).max(96);
        self.shutter = Rect::new(c.x, c.y + c.h - btn_h, c.w, btn_h);
        let status_y = self.shutter.y - line - 12;
        if let Some((pw, ph)) = sh.picture {
            let (room_w, room_h) = (c.w, status_y - top - 12);
            let (dw, dh) = if room_w * ph <= room_h * pw { (room_w, room_w * ph / pw) } else { (room_h * pw / ph, room_h) };
            let _ = f.list().blit_scaled(ImageId(PICTURE_ID), Rect::new(c.x + (c.w - dw) / 2, top + (room_h - dh) / 2, dw, dh), 12, 255);
        }
        let text = if !sh.saved.is_empty() {
            sh.saved.clone()
        } else if sh.picture.is_some() {
            format!("{}  (frame {}, test pattern)", sh.status, sh.sequence)
        } else {
            sh.status.clone()
        };
        f.text(c.x, status_y, FaceId::Title, Ink::Dim, &text);
        f.button(self.shutter, Tone::Accent, "Take photo", self.pressed);
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let inside = x >= self.shutter.x && x < self.shutter.x + self.shutter.w && y >= self.shutter.y && y < self.shutter.y + self.shutter.h;
        match phase {
            Phase::Down => {
                self.pressed = inside;
                inside
            }
            Phase::Up => {
                let was = core::mem::take(&mut self.pressed);
                if was && inside {
                    let mut sh = self.shared.borrow_mut();
                    sh.take = true;
                    sh.saved = String::from("Taking the photo...");
                }
                was
            }
            Phase::Cancel => core::mem::take(&mut self.pressed),
            _ => false,
        }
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
    let _ = fs::create_dir("/data/Pictures");
    let mut n = 1u32;
    let path = loop {
        let p = format!("/data/Pictures/IMG_{n:04}.bmp");
        if fs::File::open(&p).is_err() {
            break p;
        }
        n += 1;
        if n > 9999 {
            return Err("Too many photos");
        }
    };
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

/// Open the camera while the window shows, take frames, show them.
async fn pump(media: Media, win: AppWindow, shared: Rc<RefCell<Shared>>) {
    let mut camera = None;
    let mut pixels: Vec<u32> = Vec::new();
    let mut saved_at = 0u64;
    let params = Params { bayer: Bayer::Rggb, black: 0, gains: Gains::UNITY };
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
        let win = app::open(ctx, "Camera", CameraView { shared: shared.clone(), shutter: Rect::new(0, 0, 0, 0), pressed: false });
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
