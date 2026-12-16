use metallium_draw::{CommandList, FaceId, Rect, ImageId, ImageRef, Images};
use metallium_draw_soft::render_at;
use metallium_gfx::{Canvas, Rect as GRect};
use std::time::Instant;
fn main() {
    let (w, h) = (1080i32, 2275i32);
    let mut buf = vec![0x202020u32; (w * 2340) as usize];
    let side = w / 5; let gap = (w - 4 * side) / 5;
    let mut cmds: Vec<(&str, CommandList)> = Vec::new();
    let mut l = CommandList::new();
    for i in 0..4 { let x = gap + i * (side + gap); l.fill_round(Rect::new(x, 40, side, side), side / 3, 0x3B4660, 255).unwrap(); }
    cmds.push(("4 tiles solid round", l));
    let mut l = CommandList::new();
    for i in 0..4 { let x = gap + i * (side + gap); l.label(x + side / 8, 40 + side + 14, FaceId::Caption, 0xFFFFFF, 220, "Bluetooth").unwrap(); }
    cmds.push(("4 captions", l));
    let mut l = CommandList::new();
    l.label(gap, 300, FaceId::Title, 0xFFFFFF, 255, "Notifications").unwrap();
    l.label(gap, 360, FaceId::Body, 0xFFFFFF, 150, "Nothing new").unwrap();
    cmds.push(("title+body", l));
    for (name, l) in &cmds {
        let t = Instant::now();
        for _ in 0..20 {
            let mut c = Canvas::new(&mut buf, w, 2340, w);
            c.set_clip(GRect::new(0, 65, w, h));
            render_at(l, &NoImages, &mut c, 0, 65);
        }
        println!("{name}: {:?} per run", t.elapsed() / 20);
    }
}
struct NoImages;
impl Images for NoImages { fn image(&self, _: ImageId) -> Option<ImageRef<'_>> { None } }
