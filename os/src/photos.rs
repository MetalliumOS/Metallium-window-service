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
    // (the file is read a row at a time, only the rows a picture of this step needs: a still of several megapixels is some 12 MB, which is more than a program's heap)
    use metallium_programs::fs::SeekFrom;
    use metallium_programs::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut head = [0u8; 54];
    f.read_exact(&mut head).ok()?;
    if &head[0..2] != b"BM" || u16::from_le_bytes([head[28], head[29]]) != 24 {
        return None;
    }
    let rd32 = |i: usize| i32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    let (off, w, h) = (rd32(10) as usize, rd32(18), rd32(22));
    if w <= 0 || h <= 0 || step == 0 {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let stride = (w * 3 + 3) & !3;
    let (ow, oh) = (w / step, h / step);
    let mut out = alloc::vec![0u32; ow * oh];
    // the rows come in file order (the bottom of the picture first), a chunk of them per read: one request a row would take far too long for a picture of 2000 rows
    const CHUNK_ROWS: usize = 16;
    let mut chunk = alloc::vec![0u8; stride * CHUNK_ROWS];
    f.seek(SeekFrom::Start(off as u64)).ok()?;
    let mut file_row = 0;
    while file_row < h {
        let n = CHUNK_ROWS.min(h - file_row);
        if f.read_exact(&mut chunk[..stride * n]).is_err() {
            metallium_programs::println!("[photos] {path}: reading rows {file_row}.. of {h} failed");
            return None;
        }
        for k in 0..n {
            let y = h - 1 - (file_row + k); // the row's place from the top of the picture
            if y % step != 0 || y / step >= oh {
                continue;
            }
            let row = &chunk[k * stride..(k + 1) * stride];
            let oy = y / step;
            for ox in 0..ow {
                let p = ox * step * 3;
                out[oy * ow + ox] = (row[p + 2] as u32) << 16 | (row[p + 1] as u32) << 8 | row[p] as u32;
            }
        }
        file_row += n;
    }
    Some((ow, oh, out))
}
