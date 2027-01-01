//! The wallpaper photo as the look shows it (blurred, vivid, styled): what the tiles, the shade and the keyboard's lit keys have behind their tint.
use alloc::vec::Vec;

/// The system photo's size (three bytes a pixel in its file).
pub const W: i32 = 540;
pub const H: i32 = 1170;

/// A small photo of `w` x `h` enlarged to the system photo's size (bilinear, with an ordered dither so that a slow gradient has no bands). The wallpapers
/// that are soft all over are kept small.
pub fn enlarged(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (tw, th) = (W as usize, H as usize);
    if w == 0 || h == 0 || rgb.len() != w * h * 3 {
        return Vec::new();
    }
    // (where a target pixel's middle falls in the source: the two pixels it lies between and how far along, of 256)
    let at = |i: usize, to: usize, from: usize| {
        let p = ((2 * i as i64 + 1) * from as i64 * 128 / to as i64 - 128).clamp(0, (from as i64 - 1) * 256) as usize;
        (p >> 8, (p >> 8).min(from - 1).saturating_add(1).min(from - 1), (p & 255) as u32)
    };
    const BAYER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let mut out = Vec::with_capacity(tw * th * 3);
    for y in 0..th {
        let (y0, y1, fy) = at(y, th, h);
        for x in 0..tw {
            let (x0, x1, fx) = at(x, tw, w);
            let d = BAYER[y & 3][x & 3] * 4096 + 2048;
            for c in 0..3 {
                let v = |x: usize, y: usize| rgb[(y * w + x) * 3 + c] as u32;
                let top = v(x0, y0) * (256 - fx) + v(x1, y0) * fx;
                let bottom = v(x0, y1) * (256 - fx) + v(x1, y1) * fx;
                out.push(((top * (256 - fy) + bottom * fy + d) >> 16).min(255) as u8);
            }
        }
    }
    out
}

/// The photo blurred as Look & feel's glass blur says (`blur`, in screen pixels on a screen `screen_w` wide): three box blurs each way, near enough a
/// gaussian. The tiles show the wallpaper, so this is how blurred they are; done once a look, not every frame.
pub fn blurred(rgb: &[u8], blur: u8, screen_w: i32) -> Vec<u32> {
    blurred_sized(rgb, W as usize, H as usize, blur, screen_w)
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

/// The photo treated as `style` says (an index into the look's `STYLES`: 0 as it is, lighter, darker, in the colours of `accent` (dark to the accent to light), or
/// with `accent` blended over it as photo editors do (burn, dodge, multiply, screen, overlay, soft light, hard light, color). For the blends that only darken, the
/// accent is taken halfway to white, and for the dodge halved: a strong accent would leave black, or white, and no picture.
pub fn styled(px: &mut [u32], style: u8, accent: u32) {
    let (ar, ag, ab) = ((accent >> 16 & 255) as i32, (accent >> 8 & 255) as i32, (accent & 255) as i32);
    // (a blend is each channel's own: worked out once for its 256 values, not for every pixel, so that a change of the accent shows at once)
    if (4..=10).contains(&style) {
        let table = |c: i32| core::array::from_fn::<u8, 256, _>(|a| blend(style, a as i32, c).clamp(0, 255) as u8);
        let (tr, tg, tb) = (table(ar), table(ag), table(ab));
        for p in px.iter_mut() {
            *p = (tr[(*p >> 16 & 255) as usize] as u32) << 16 | (tg[(*p >> 8 & 255) as usize] as u32) << 8 | tb[(*p & 255) as usize] as u32;
        }
        return;
    }
    for p in px.iter_mut() {
        let (r, g, b) = ((*p >> 16 & 255) as i32, (*p >> 8 & 255) as i32, (*p & 255) as i32);
        let l = (r * 299 + g * 587 + b * 114) / 1000;
        let (r, g, b) = match style {
            1 => (r + (255 - r) * 35 / 100, g + (255 - g) * 35 / 100, b + (255 - b) * 35 / 100),
            2 => (r * 60 / 100, g * 60 / 100, b * 60 / 100),
            3 => {
                let duo = |a: i32| if l < 128 { a * l / 128 } else { a + (255 - a) * (l - 128) / 128 };
                (duo(ar), duo(ag), duo(ab))
            }
            // (the accent's colour with the photo's light and dark)
            11 => {
                let al = (ar * 299 + ag * 587 + ab * 114) / 1000;
                (l + ar - al, l + ag - al, l + ab - al)
            }
            _ => return,
        };
        *p = (r.clamp(0, 255) as u32) << 16 | (g.clamp(0, 255) as u32) << 8 | b.clamp(0, 255) as u32;
    }
}

/// One channel of the photo (`a`) with one of the accent (`c`) in blend `style` (4 to 10, as `styled` counts them).
fn blend(style: u8, a: i32, c: i32) -> i32 {
    let (light, dim) = ((c + 255) / 2, c / 2);
    let overlay = |a: i32, c: i32| if a < 128 { 2 * a * c / 255 } else { 255 - 2 * (255 - a) * (255 - c) / 255 };
    match style {
        4 => (255 - (255 - a) * 255 / light.max(1)).max(0),
        5 => (a * 255 / (255 - dim).max(1)).min(255),
        6 => a * light / 255,
        7 => 255 - (255 - a) * (255 - c) / 255,
        8 => overlay(a, c),
        9 => ((255 - 2 * c) * a / 255 * a + 2 * a * c) / 255,
        _ => overlay(c, a),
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

#[cfg(test)]
mod style_tests {
    use super::*;

    #[test]
    fn every_style_but_the_first_changes_the_photo() {
        let photo = [0x000000u32, 0x406080, 0xC0A060, 0xFFFFFF];
        for style in 0..12u8 {
            let mut px = photo;
            styled(&mut px, style, 0x52307C);
            assert_eq!(px == photo, style == 0, "style {style}");
        }
    }
}
