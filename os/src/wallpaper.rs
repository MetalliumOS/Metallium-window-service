//! The desktop's wallpaper photo as the shell programs show it: the file, and the same photo blurred as Look & feel's glass blur says. Included by `start` and `systemui`
//! with `#[path = "../wallpaper.rs"] mod wallpaper;`, so the tiles and the shade's panes show exactly the same picture.
extern crate alloc;
use alloc::vec::Vec;
use metallium_programs::fs;

/// A wallpaper's size as it is drawn from, three bytes a pixel.
pub const PHOTO_W: i32 = 540;
pub const PHOTO_H: i32 = 1170;
pub const PHOTO_ID: u32 = metallium_window::proto::MAGIC_IMAGE;

/// The wallpapers (the look's `wallpaper`): data files of the desktop (`os/share/`), not part of the program. Soft designs, kept at a third of the size each way.
const PATHS: [&str; 2] = ["/system/usr/share/desktop/wallpaper-indigo.rgb", "/system/usr/share/desktop/wallpaper-pbx200.rgb"];
pub const SMALL_W: i32 = PHOTO_W / 3;
pub const SMALL_H: i32 = PHOTO_H / 3;

/// Wallpaper `i` small, for a preview or a picker: its bytes and size. A number with no wallpaper is the first.
pub fn small(i: u8) -> Option<(Vec<u8>, i32, i32)> {
    let path = PATHS.get(i as usize).unwrap_or(&PATHS[0]);
    fs::read(path).ok().filter(|b| b.len() == (SMALL_W * SMALL_H * 3) as usize).map(|b| (b, SMALL_W, SMALL_H))
}

/// Wallpaper `i` at the size it is drawn from (three bytes a pixel: kept that way, a quarter smaller than as words, while start lives).
pub fn photo_bytes(i: u8) -> Option<Vec<u8>> {
    small(i).map(|(b, w, h)| metallium_window::photo::enlarged(&b, w as usize, h as usize))
}

/// The blur and the look's treatments (the toolkit's: the lock screen's keyboard uses them too).
pub use metallium_window::photo::{blurred, blurred_sized, styled, vivid};
