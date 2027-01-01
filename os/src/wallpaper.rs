//! The desktop's wallpaper photo as the shell programs show it: the file, and the same photo blurred as Look & feel's glass blur says. Included by `start` and `systemui`
//! with `#[path = "../wallpaper.rs"] mod wallpaper;`, so the tiles and the shade's panes show exactly the same picture.
extern crate alloc;
use alloc::vec::Vec;
use metallium_programs::fs;

/// The photo, 540 x 1170, three bytes a pixel: a data file of the desktop (`os/share/`), not part of the program.
pub const PHOTO_PATH: &str = "/system/usr/share/desktop/wallpaper.rgb";
pub const PHOTO_W: i32 = 540;
pub const PHOTO_H: i32 = 1170;
pub const PHOTO_ID: u32 = metallium_window::proto::MAGIC_IMAGE;

/// The photo's file as it is (three bytes a pixel: kept that way, a quarter smaller than as words, while start lives).
pub fn photo_bytes() -> Option<Vec<u8>> {
    fs::read(PHOTO_PATH).ok().filter(|b| b.len() == (PHOTO_W * PHOTO_H * 3) as usize)
}

/// The photo shrunk to a third each way (180 x 390: a small copy for a preview, so that blurring it again for every step of a slider is cheap): its bytes and size.
pub fn shrunk(rgb: &[u8]) -> (Vec<u8>, i32, i32) {
    let (w, h) = (PHOTO_W as usize / 3, PHOTO_H as usize / 3);
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let mut s = 0u32;
                for (dy, dx) in [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (2, 0), (2, 1), (2, 2)] {
                    s += rgb[((y * 3 + dy) * PHOTO_W as usize + x * 3 + dx) * 3 + c] as u32;
                }
                out.push((s / 9) as u8);
            }
        }
    }
    (out, w as i32, h as i32)
}

/// The blur and the look's treatments (the toolkit's: the lock screen's keyboard uses them too).
pub use metallium_window::photo::{blurred, blurred_sized, styled, vivid};
