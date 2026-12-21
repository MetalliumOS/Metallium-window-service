// The photos of the user's media folder (`permission = media`: `/data` of such a program is that shared folder, so Camera and Gallery see the same files).
// Included by those programs with `#[path = "../photos.rs"] mod photos;`.
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use metallium_programs::fs;

pub const DIR: &str = "/data/Pictures";

pub fn path(name: &str) -> String {
    format!("{DIR}/{name}")
}

/// The photos' file names, oldest first (`IMG_nnnn.bmp`).
pub fn list() -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(DIR).map(|d| d.into_iter().filter(|e| !e.is_dir && e.name.starts_with("IMG_") && e.name.ends_with(".bmp")).map(|e| e.name).collect()).unwrap_or_default();
    v.sort();
    v
}

/// The path for the next photo: one number above the highest there is.
pub fn next_path() -> String {
    let last = list().last().and_then(|n| n.strip_prefix("IMG_")?.strip_suffix(".bmp")?.parse::<u32>().ok()).unwrap_or(0);
    path(&format!("IMG_{:04}.bmp", last + 1))
}

/// Read a photo (a 24-bit BMP as Camera writes) and make a small picture of it (every fourth pixel), `0x00RRGGBB`: (width, height, pixels).
pub fn load_small(path: &str) -> Option<(usize, usize, Vec<u32>)> {
    load_step(path, 4)
}

/// The same with every `step`th pixel (a thumbnail takes a bigger step).
pub fn load_step(path: &str, step: usize) -> Option<(usize, usize, Vec<u32>)> {
    let b = fs::read(path).ok()?;
    if b.len() < 54 || &b[0..2] != b"BM" || u16::from_le_bytes([b[28], b[29]]) != 24 {
        return None;
    }
    let rd32 = |i: usize| i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let (off, w, h) = (rd32(10) as usize, rd32(18), rd32(22));
    if w <= 0 || h <= 0 {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let stride = (w * 3 + 3) & !3;
    if b.len() < off + stride * h {
        return None;
    }
    let (ow, oh) = (w / step, h / step);
    let mut out = alloc::vec![0u32; ow * oh];
    for oy in 0..oh {
        let row = off + (h - 1 - oy * step) * stride;
        for ox in 0..ow {
            let p = row + ox * step * 3;
            out[oy * ow + ox] = (b[p + 2] as u32) << 16 | (b[p + 1] as u32) << 8 | b[p] as u32;
        }
    }
    Some((ow, oh, out))
}
