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
use metallium_camera::{develop_quads, Bayer, Gains, Params};
use metallium_draw::{FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::media::{CameraError, Media};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::os::connect;
use metallium_window::ui::{Frame, Ink};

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
}

struct CameraView {
    shared: Rc<RefCell<Shared>>,
}

impl View for CameraView {
    fn draw(&mut self, f: &mut Frame) {
        let top = f.title("Camera");
        let c = f.content();
        let sh = self.shared.borrow();
        let below = c.y + c.h - top;
        let line = ui_line_height();
        if let Some((pw, ph)) = sh.picture {
            // the picture as large as fits in the room under the title and above the status line, centred
            let (room_w, room_h) = (c.w, below - line - 12);
            let (dw, dh) = if room_w * ph <= room_h * pw { (room_w, room_w * ph / pw) } else { (room_h * pw / ph, room_h) };
            let _ = f.list().blit_scaled(ImageId(PICTURE_ID), Rect::new(c.x + (c.w - dw) / 2, top + (room_h - dh) / 2, dw, dh), 12, 255);
        }
        let text = if sh.picture.is_some() { format!("{}  (frame {}, test pattern)", sh.status, sh.sequence) } else { sh.status.clone() };
        f.text(c.x, c.y + c.h - line, FaceId::Title, Ink::Dim, &text);
    }
}

fn ui_line_height() -> i32 {
    metallium_window::ui::measure(FaceId::Title, "Ag").1
}

/// Open the camera while the window shows, take frames, show them.
async fn pump(media: Media, win: AppWindow, shared: Rc<RefCell<Shared>>) {
    let mut camera = None;
    let mut pixels: Vec<u32> = Vec::new();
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
        let Some(c) = camera.as_ref() else { continue };
        let lost = match c.next() {
            Ok(frame) => {
                let made = develop_quads(frame.data(), c.width(), c.height(), &params, STEP, &mut pixels);
                let seq = frame.sequence;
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
        let win = app::open(ctx, "Camera", CameraView { shared: shared.clone() });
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
