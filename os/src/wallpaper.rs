//! The desktop's wallpaper photo as the shell programs show it: the file, and the same photo blurred as Look & feel's glass blur says. Included by `start` and `systemui`
//! with `#[path = "../wallpaper.rs"] mod wallpaper;`, so the tiles and the shade's panes show exactly the same picture.
extern crate alloc;
use alloc::vec::Vec;
use metallium_programs::fs;

/// The photo, 540 x 1170, three bytes a pixel: a data file of the desktop (`os/share/`), not part of the program.
pub const PHOTO_PATH: &str = "/system/usr/share/desktop/wallpaper.rgb";
pub const PHOTO_W: i32 = 540;
pub const PHOTO_H: i32 = 1170;
pub const PHOTO_ID: u32 = 1;

/// The photo's file as it is (three bytes a pixel: kept that way, a quarter smaller than as words, while start lives).
pub fn photo_bytes() -> Option<Vec<u8>> {
    fs::read(PHOTO_PATH).ok().filter(|b| b.len() == (PHOTO_W * PHOTO_H * 3) as usize)
}

/// The photo blurred as Look & feel's glass blur says (`blur`, in screen pixels on a screen `screen_w` wide): three box blurs each way, near enough a
/// gaussian. The tiles show the wallpaper, so this is how blurred they are; done once a look, not every frame.
pub fn blurred(rgb: &[u8], blur: u8, screen_w: i32) -> Vec<u32> {
    blurred_sized(rgb, PHOTO_W as usize, PHOTO_H as usize, blur, screen_w)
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

/// [`blurred`] for a photo of `w` x `h` pixels (a shrunk one's blur is the same in screen pixels).
pub fn blurred_sized(rgb: &[u8], w: usize, h: usize, blur: u8, screen_w: i32) -> Vec<u32> {
    let r = ((blur as i32 * w as i32 / screen_w.max(1)) / 2).clamp(0, 60) as usize;
    let mut a: Vec<u32> = rgb.chunks_exact(3).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
    if r == 0 || a.len() != w * h {
        return a;
    }
    let mut b = alloc::vec![0u32; w * h];
    // one pass along a line of `n` pixels `step` apart from `start`, from `src` to `dst`: each the mean of the 2r+1 round it (the edge pixel repeated)
    let pass = |src: &[u32], dst: &mut [u32], start: usize, step: usize, n: usize| {
        let at = |i: isize| src[start + (i.clamp(0, n as isize - 1) as usize) * step];
        let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
        for i in -(r as isize)..=(r as isize) {
            let p = at(i);
            sr += p >> 16 & 255;
            sg += p >> 8 & 255;
            sb += p & 255;
        }
        let d = (2 * r + 1) as u32;
        for i in 0..n as isize {
            dst[start + i as usize * step] = (sr / d) << 16 | (sg / d) << 8 | sb / d;
            let (o, n2) = (at(i - r as isize), at(i + r as isize + 1));
            sr = sr + (n2 >> 16 & 255) - (o >> 16 & 255);
            sg = sg + (n2 >> 8 & 255) - (o >> 8 & 255);
            sb = sb + (n2 & 255) - (o & 255);
        }
    };
    for _ in 0..3 {
        for y in 0..h {
            pass(&a, &mut b, y * w, 1, w);
        }
        for x in 0..w {
            pass(&b, &mut a, x, w, h);
        }
    }
    a
}

/// The photo treated as `style` says (an index into the look's `STYLES`: 0 as it is, lighter, darker, grey, in the colours of `accent` (dark to the accent to light), sepia,
/// inverted).
pub fn styled(px: &mut [u32], style: u8, accent: u32) {
    let (ar, ag, ab) = ((accent >> 16 & 255) as i32, (accent >> 8 & 255) as i32, (accent & 255) as i32);
    for p in px.iter_mut() {
        let (r, g, b) = ((*p >> 16 & 255) as i32, (*p >> 8 & 255) as i32, (*p & 255) as i32);
        let l = (r * 299 + g * 587 + b * 114) / 1000;
        let (r, g, b) = match style {
            1 => (r + (255 - r) * 35 / 100, g + (255 - g) * 35 / 100, b + (255 - b) * 35 / 100),
            2 => (r * 60 / 100, g * 60 / 100, b * 60 / 100),
            3 => (l, l, l),
            4 => {
                let duo = |a: i32| if l < 128 { a * l / 128 } else { a + (255 - a) * (l - 128) / 128 };
                (duo(ar), duo(ag), duo(ab))
            }
            5 => ((r * 393 + g * 769 + b * 189) / 1000, (r * 349 + g * 686 + b * 168) / 1000, (r * 272 + g * 534 + b * 131) / 1000),
            6 => (255 - r, 255 - g, 255 - b),
            _ => return,
        };
        *p = (r.clamp(0, 255) as u32) << 16 | (g.clamp(0, 255) as u32) << 8 | b.clamp(0, 255) as u32;
    }
}

/// Every pixel's colour pushed away from its grey (`vibrancy` percent: 100 leaves the photo as it is, 0 makes it grey, 200 doubles the saturation).
pub fn vivid(px: &mut [u32], vibrancy: u8) {
    if vibrancy == 100 {
        return;
    }
    let k = vibrancy as i32;
    for p in px.iter_mut() {
        let (r, g, b) = ((*p >> 16 & 255) as i32, (*p >> 8 & 255) as i32, (*p & 255) as i32);
        let l = (r * 299 + g * 587 + b * 114) / 1000;
        let f = |c: i32| (l + (c - l) * k / 100).clamp(0, 255) as u32;
        *p = f(r) << 16 | f(g) << 8 | f(b);
    }
}

