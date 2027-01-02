extern crate std;
use super::*;
use metallium_draw::Rect as DRect;
use metallium_gfx::Rect;
use metallium_window_service::{HeapPages, Pages, SoftFrame, SoftScene, WindowService};

/// The service in the same process: what a program's system calls would reach.
struct Loop {
    s: WindowService<HeapPages>,
    id: u32,
    waits: std::vec::Vec<(usize, u32)>,
    soft: SoftScene,
}

impl Loop {
    /// A frame, when one is wanted: the scene drawn by the CPU into `buf` (240 x 320, the whole screen).
    fn compose(&mut self, buf: &mut [u32]) -> Option<Rect> {
        if !self.s.needs_frame() {
            return None;
        }
        assert!(self.s.compose_scene(&mut SoftFrame { soft: &mut self.soft, buf, stride: 240, size: (240, 320) }));
        Some(Rect::new(0, 0, 240, 320))
    }
}

impl Transport for Loop {
    fn call(&mut self, w: [u64; 3]) -> [u64; 3] {
        self.s.request(self.id, w)
    }
    fn page(&mut self, _slot: u64) -> Option<&mut [u32]> {
        self.s.pages().get(self.id)
    }
    fn wait(&mut self, _slot: u64, word: usize, value: u32, _ticks: u64) {
        self.waits.push((word, value));
    }
}

fn setup(shell: bool) -> Loop {
    let mut s = WindowService::new(240, 320, HeapPages::default());
    assert!(s.connect(1, shell));
    Loop { s, id: 1, waits: std::vec::Vec::new(), soft: SoftScene::default() }
}

fn px(buf: &[u32], x: usize, y: usize) -> u32 {
    buf[y * 240 + x] & 0xFFFFFF
}

#[test]
fn a_program_opens_a_window_draws_and_hears_back() {
    let mut t = setup(false);
    let mut c = Connection::connect(&mut t).unwrap();
    assert_eq!(c.screen(), (240, 320));
    let w = c.create(&mut t, Kind::App, (0, 0), None).unwrap();
    assert_eq!(c.next_event(&mut t), Some(Event::Configure { window: 0, w: 240, h: 320, state: 3 }));
    assert_eq!(c.size(w), (240, 320));
    assert!(c.is_shown(w) && c.is_focused(w));
    assert_eq!(c.events(&mut t), std::vec![Event::Focus { window: 0, gained: true }]);
    c.set_title(&mut t, w, "Home").unwrap();
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, 240, 320), 0x204080).unwrap();
    c.draw(&mut t, w, &l, true).unwrap();
    let mut buf = std::vec![0u32; 240 * 320];
    assert_eq!(t.compose(&mut buf), Some(Rect::new(0, 0, 240, 320)));
    assert_eq!(px(&buf, 10, 10), 0x204080);
    assert_eq!(c.events(&mut t), std::vec![Event::FrameDone { window: 0 }]);
    // nothing to read: wait goes to the system; with an event waiting it does not
    c.wait(&mut t, 50);
    assert_eq!(t.waits.len(), 1);
    t.s.key(7, true, 0);
    c.wait(&mut t, 50);
    assert_eq!(t.waits.len(), 1);
    assert_eq!(c.next_event(&mut t), Some(Event::Key { window: 0, code: 7, down: true, mods: 0 }));
    c.destroy(&mut t, w);
    t.compose(&mut buf);
    assert_eq!(px(&buf, 10, 10), 0);
}

#[test]
fn a_large_list_goes_in_pieces() {
    let mut t = setup(false);
    let mut c = Connection::connect(&mut t).unwrap();
    let w = c.create(&mut t, Kind::App, (0, 0), None).unwrap();
    c.events(&mut t);
    let mut l = CommandList::new();
    for i in 0..600 {
        l.fill(DRect::new(i % 240, (i * 7) % 320, 5, 5), 0x100000 + i as u32 * 97).unwrap();
    }
    l.fill(DRect::new(0, 0, 3, 3), 0xFFFFFF).unwrap();
    assert!(wire::encode(&l).unwrap().len() > session::SCRATCH_BYTES, "the test needs a list that does not fit one request");
    c.draw(&mut t, w, &l, false).unwrap();
    let mut buf = std::vec![0u32; 240 * 320];
    t.compose(&mut buf);
    assert_eq!(px(&buf, 1, 1), 0xFFFFFF);
}

#[test]
fn permissions_and_errors_reach_the_program() {
    let mut t = setup(false);
    let mut c = Connection::connect(&mut t).unwrap();
    assert!(c.create(&mut t, Kind::Overlay, (100, 20), None).unwrap_err().is_permission());
    let long = "x".repeat(MAX_TITLE + 1);
    let w = c.create(&mut t, Kind::App, (0, 0), None).unwrap();
    assert!(c.set_title(&mut t, w, &long).is_err());
    assert!(c.set_glass(&mut t, w, MAX_GLASS, (0, 0, 10, 10), GlassSpec::default()).is_err());
    assert!(c.set_glass(&mut t, w, 0, (0, 0, 0, 10), GlassSpec::default()).is_err());
    // eight windows at most; a free number is used again
    let mut open = std::vec![w];
    while let Ok(x) = c.create(&mut t, Kind::App, (0, 0), None) {
        open.push(x);
    }
    assert_eq!(open.len(), MAX_WINDOWS);
    c.destroy(&mut t, open[3]);
    assert_eq!(c.create(&mut t, Kind::App, (0, 0), None).unwrap(), open[3]);
}

#[test]
fn a_shell_client_puts_glass_over_the_app_and_it_shows() {
    let mut t = setup(true);
    let mut c = Connection::connect(&mut t).unwrap();
    let app = c.create(&mut t, Kind::App, (0, 0), None).unwrap();
    let mut l = CommandList::new();
    for i in 0..60 {
        l.fill(DRect::new(i * 4, 0, 4, 320), if i % 2 == 0 { 0xFFFFFF } else { 0x000000 }).unwrap();
    }
    c.draw(&mut t, app, &l, false).unwrap();
    let dock = c.create(&mut t, Kind::Overlay, (200, 60), None).unwrap();
    c.set_rect(&mut t, dock, 20, 240, 200, 60).unwrap();
    c.draw(&mut t, dock, &CommandList::new(), false).unwrap();
    let mut buf = std::vec![0u32; 240 * 320];
    t.compose(&mut buf);
    let plain: std::vec::Vec<u32> = buf.clone();
    c.set_glass(&mut t, dock, 0, (0, 0, 200, 60), GlassSpec { radius: 30, tint_alpha: 0, specular: 0, ..GlassSpec::default() }).unwrap();
    t.compose(&mut buf);
    assert_eq!(px(&buf, 5, 5), px(&plain, 5, 5), "outside the dock nothing changes");
    let row = |b: &[u32]| (b[270 * 240 + 100..270 * 240 + 140].iter().map(|p| p & 0xFF).max().unwrap(), b[270 * 240 + 100..270 * 240 + 140].iter().map(|p| p & 0xFF).min().unwrap());
    let (a, b) = (row(&plain), row(&buf));
    assert!(a.0 - a.1 > 200 && b.0 - b.1 < 80, "{a:?} -> {b:?}: the stripes behind the dock are blurred");
    // clearing it brings the stripes back
    c.clear_glass(&mut t, dock, 0).unwrap();
    t.compose(&mut buf);
    assert!(buf == plain);
}

#[test]
fn bye_removes_every_window() {
    let mut t = setup(false);
    let mut c = Connection::connect(&mut t).unwrap();
    let w = c.create(&mut t, Kind::App, (0, 0), None).unwrap();
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, 240, 320), 0xFFFFFF).unwrap();
    c.draw(&mut t, w, &l, false).unwrap();
    let mut buf = std::vec![0u32; 240 * 320];
    t.compose(&mut buf);
    c.bye(&mut t);
    t.compose(&mut buf);
    assert_eq!(px(&buf, 10, 10), 0);
}

#[test]
fn a_pull_goes_down_and_a_swipe_goes_sideways_and_quickly() {
    use crate::gesture::{pull, swipe, Swipe, PULL};
    assert_eq!(pull(0, PULL), 1000);
    assert_eq!(pull(0, PULL / 2), 500);
    assert_eq!((pull(0, -PULL), pull(PULL, PULL), pull(0, 10)), (0, 0, 0), "up, slanted and barely moved are no pull");
    assert_eq!(swipe(-400, 30, 20), Some(Swipe::Left));
    assert_eq!(swipe(400, -30, 20), Some(Swipe::Right));
    assert_eq!((swipe(100, 0, 20), swipe(400, 300, 20), swipe(400, 0, 200)), (None, None, None), "short, slanted and slow are no swipe");
}

/// Pictures of the toolkit's list pieces, to look at while designing (not a check): `PREVIEW=/some/dir cargo test -p metallium-window preview -- --ignored`.
#[test]
#[ignore]
fn preview() {
    use crate::ui::{Frame, Icon, Ink, RowLook, Theme};
    use metallium_draw::Rect;
    extern crate std;
    let Ok(dir) = std::env::var("PREVIEW") else { return };
    let (w, h) = (1080, 2340);
    let save = |name: &str, f: Frame| {
        let l = f.into_list();
        let mut buf = std::vec![0u32; (w * h) as usize];
        let mut c = metallium_gfx::Canvas::new(&mut buf, w, h, w);
        metallium_draw_soft::render(&l, &metallium_draw::NoImages, &mut c);
        let mut out = std::format!("P6 {w} {h} 255\n").into_bytes();
        for p in &buf {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        std::fs::write(std::format!("{dir}/{name}.ppm"), out).unwrap();
    };
    let mut f = Frame::new((w as u32, h as u32), (80, 150), Theme::default());
    let c = f.content();
    let mut y = f.title("Settings");
    let row_h = f.row_height();
    let m = f.margin();
    let pad = (row_h / 5).max(12);
    f.list_row(Rect::new(c.x, y, c.w, row_h), Some(Icon::Letter), "computer", "Administrator", "", RowLook { chevron: true, ..RowLook::default() }, false);
    y += row_h + m / 2;
    let groups: [(&str, &[(Icon, &str, &str)]); 3] = [
        ("Network", &[(Icon::Wifi(0), "Wi-Fi", "Connected to DG-Gast"), (Icon::Bluetooth, "Bluetooth", "Not implemented yet")]),
        ("Device", &[(Icon::Display, "Display", "Brightness 100 %"), (Icon::Sound, "Sound", "Volume 60 %"), (Icon::Battery, "Battery", "52 %, charging"), (Icon::Storage, "Storage", "108.6 GB free of 110.0 GB")]),
        ("Personal", &[(Icon::Look, "Look & feel", "Blue accent"), (Icon::Apps, "Apps", "Permissions"), (Icon::User, "Users", "1 user"), (Icon::Time, "Date & time", "14:15, 30 December 2026"), (Icon::About, "About", "MetalliumOS")]),
    ];
    for (name, rows) in groups {
        y += f.heading(c.x + pad, y + m / 2, name) + m;
        for (i, (icon, title, summary)) in rows.iter().enumerate() {
            f.list_row(Rect::new(c.x, y, c.w, row_h), Some(*icon), title, summary, "", RowLook { chevron: true, dim: *title == "Bluetooth", ..RowLook::default() }, i == 1 && name == "Device");
            y += row_h;
        }
    }
    save("main", f);
    let mut f = Frame::new((w as u32, h as u32), (80, 150), Theme::default());
    let c = f.content();
    let mut y = f.title("Symbols");
    let icons = [Icon::Wifi(0), Icon::Wifi(1), Icon::Wifi(2), Icon::Wifi(3), Icon::Bluetooth, Icon::Display, Icon::Look, Icon::Sound, Icon::Battery, Icon::Storage, Icon::Apps, Icon::User, Icon::Time, Icon::About, Icon::Lock, Icon::Chevron, Icon::Check, Icon::Airplane, Icon::Record];
    for (i, icon) in icons.iter().enumerate() {
        let (col, line) = (i as i32 % 4, i as i32 / 4);
        f.icon(Rect::new(c.x + col * 250, y + line * 250, 200, 200), *icon, Ink::Primary);
        f.icon(Rect::new(c.x + col * 250 + 200, y + line * 250 + 150, 48, 48), *icon, Ink::Primary);
    }
    y += 5 * 250;
    y += f.hero(c.x, y, "52 %", "Charging") + m;
    f.progress(Rect::new(c.x, y, c.w, 24), 520);
    y += 24 + m;
    for (i, (ssid, level)) in [("DG-Gast", 3u8), ("Ziggo-1234", 2), ("printer", 1)].iter().enumerate() {
        f.list_row(Rect::new(c.x, y, c.w, row_h), Some(Icon::Wifi(*level)), ssid, if i == 0 { "Connected" } else { "Secured" }, "", RowLook { plain: true, divider: true, ..RowLook::default() }, false);
        y += row_h;
    }
    save("pieces", f);
    // a page of values, as Settings' Battery is
    let mut f = Frame::new((w as u32, h as u32), (80, 150), Theme::default());
    let c = f.content();
    let mut y = f.title("Battery");
    let line = row_h * 3 / 4;
    y += f.hero(c.x + pad, y, "52 %", "Charging") + m;
    f.progress(Rect::new(c.x + pad, y, c.w - 2 * pad, 16), 520);
    y += 16 + 2 * m;
    y += f.heading(c.x + pad, y, "Details") + m / 2;
    for (name, value) in [("Voltage", "4.01 V"), ("Current", "412 mA"), ("Temperature", "31.5 \u{b0}C")] {
        f.list_row(Rect::new(c.x, y, c.w, line), None, name, "", value, RowLook { divider: true, ..RowLook::default() }, false);
        y += line;
    }
    y += m;
    y += f.heading(c.x + pad, y, "Not implemented yet") + m / 2;
    f.list_row(Rect::new(c.x, y, c.w, line), None, "Battery saver", "", "", RowLook { dim: true, ..RowLook::default() }, false);
    y += line + m;
    f.switch_row(Rect::new(c.x, y, c.w, row_h), "Wi-Fi", "Connected to DG-Gast", true, true, false);
    y += row_h;
    f.list_row(Rect::new(c.x, y, c.w, line), None, "Wallpaper style", "", "Darken", RowLook { chevron: true, ..RowLook::default() }, false);
    y += line + m;
    f.button(Rect::new(c.x + pad, y, c.w - 2 * pad, line), crate::ui::Tone::Control, "Scan again", false);
    save("values", f);
}

// (on the phone a step of a slide that draws anything takes longer than the screen's 16.7 ms: the row of names alone, drawn into the page, did)
#[test]
fn a_slide_between_tabs_draws_nothing_again() {
    use crate::pieces::{self, Part, Stage};
    use crate::scroll::Scroll;
    use crate::ui::{Frame, TabTouch, Tabs, Tone};
    const W: i32 = 1080;
    const H: i32 = 2340;
    /// The app window's side of [`pieces::place`].
    struct Screen<'a>(&'a mut Connection, &'a mut Loop, Window);
    impl Stage<Window> for Screen<'_> {
        fn hold(&mut self) -> bool {
            self.0.hold(self.1, self.2, true).is_ok()
        }
        fn create(&mut self, size: (u32, u32)) -> Option<Window> {
            self.0.create(self.1, Kind::Popup, size, Some(self.2)).ok()
        }
        fn destroy(&mut self, w: Window) {
            self.0.destroy(self.1, w)
        }
        fn draw(&mut self, w: Window, list: &CommandList) {
            self.0.draw(self.1, w, list, false).unwrap()
        }
        fn set_layer(&mut self, w: Window, l: pieces::Layer) {
            self.0.set_layer_rect(self.1, w, l).unwrap()
        }
        fn move_layers(&mut self, m: &[(Window, pieces::Layer)]) {
            self.0.set_layer_rects(self.1, m).unwrap()
        }
        fn set_rect(&mut self, w: Window, r: DRect) {
            self.0.set_rect(self.1, w, r.x, r.y, r.w as u32, r.h as u32).unwrap()
        }
    }
    let mut s = WindowService::new(W, H, HeapPages::default());
    assert!(s.connect(1, false));
    let mut t = Loop { s, id: 1, waits: std::vec::Vec::new(), soft: SoftScene::default() };
    let mut c = Connection::connect(&mut t).unwrap();
    let app = c.create(&mut t, Kind::App, (0, 0), None).unwrap();
    let mut buf = std::vec![0u32; (W * H) as usize];
    let (names, area) = (DRect::new(0, 280, W, 100), DRect::new(0, 400, W, 1800));
    let mut tabs = Tabs::new(4);
    let mut scrolls: [Scroll; 4] = core::array::from_fn(|_| Scroll::new());
    let mut parts: std::vec::Vec<Part<Window>> = std::vec::Vec::new();
    let mut known = std::vec::Vec::new();
    // one picture of the app, as the app window makes it, then the screen's; `settle`: until nothing is left to draw. The pixels drawn again.
    let mut step = |t: &mut Loop, c: &mut Connection, tabs: &Tabs, now: u64, settle: bool| {
        let mut f = Frame::new((W as u32, H as u32), (80, 120), Default::default()).at(now).layered().over_wallpaper().remembering(known.clone());
        f.tabs(names, &["Controls", "Text", "Lists", "Look"], tabs);
        f.pivot(area, tabs, |f, tab| {
            f.scrolled(area, &mut scrolls[tab], 4000, |f, y| {
                for i in 0..36 {
                    f.button(DRect::new(40, y + 20 + i * 110, 1000, 96), Tone::Control, "A button", false);
                }
            })
        });
        let (list, subs) = f.into_parts();
        known = subs.iter().map(|p| (p.key, p.paged, p.holes.clone())).collect();
        let (new, held) = pieces::place(&mut Screen(c, t, app), core::mem::take(&mut parts), W as u32, subs);
        parts = new;
        c.draw(t, app, &list, false).unwrap();
        if held {
            c.hold(t, app, false).unwrap();
        }
        for _ in 0..200 {
            assert!(t.s.compose_scene(&mut SoftFrame { soft: &mut t.soft, buf: &mut buf, stride: W as usize, size: (W, H) }));
            if !settle || !t.s.needs_frame() {
                break;
            }
        }
        t.s.take_stats().redrawn_px
    };
    step(&mut t, &mut c, &tabs, 100, true);
    tabs.pointer(area, 1, Phase::Down, 900, 900, 200);
    for (i, x) in [800, 650, 400].into_iter().enumerate() {
        let now = 201 + i as u64;
        tabs.pointer(area, 1, Phase::Move, x, 900, now);
        assert_eq!(step(&mut t, &mut c, &tabs, now, false), 0, "a step of the drag, to {x}");
    }
    assert_eq!(tabs.pointer(area, 1, Phase::Up, 400, 900, 204), TabTouch::Changed);
    // (the chosen name is another now: the names are drawn once more)
    step(&mut t, &mut c, &tabs, 205, false);
    for now in [210, 218, 226] {
        assert_eq!(step(&mut t, &mut c, &tabs, now, false), 0, "a step of the slide, at {now}");
    }
    step(&mut t, &mut c, &tabs, 260, true);
    // the names are still where they are tapped: the one after the chosen ("Lists") stands right of it
    tabs.pointer(names, 2, Phase::Down, 300, 330, 300);
    assert_eq!(tabs.pointer(names, 2, Phase::Up, 300, 330, 301), TabTouch::Changed);
    assert_eq!((tabs.index, step(&mut t, &mut c, &tabs, 360, true) > 0), (2, true));
}
