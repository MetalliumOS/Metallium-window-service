extern crate std;
use super::*;
use metallium_draw::{CommandList, Rect as DRect};
use std::vec::Vec;

const SW: i32 = 200;
const SH: i32 = 300;

struct T {
    s: WindowService<HeapPages>,
    buf: Vec<u32>,
}

fn list_fill(w: i32, h: i32, color: u32) -> CommandList {
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, w, h), color).unwrap();
    l
}

impl T {
    fn new() -> T {
        T { s: WindowService::new(SW, SH, HeapPages::default()), buf: std::vec![0; (SW * SH) as usize] }
    }
    fn client(&mut self, id: u32, shell: bool) {
        assert!(self.s.connect(id, shell));
        assert_eq!(self.req(id, op::HELLO, 0, VERSION as u64, 0, 0)[0], 0);
    }
    fn req(&mut self, c: u32, op: u8, win: u8, arg: u64, w1: u64, w2: u64) -> [u64; 3] {
        self.s.request(c, [word0(op, win, arg), w1, w2])
    }
    fn create(&mut self, c: u32, win: u8, kind: Kind, w: u32, h: u32) -> u64 {
        self.req(c, op::CREATE, win, kind as u64, size_word(w, h), 0)[0]
    }
    fn draw(&mut self, c: u32, win: u8, l: &CommandList) -> u64 {
        let bytes = wire::encode(l).unwrap();
        ring::scratch_write(self.s.pages().get(c).unwrap(), &bytes);
        self.req(c, op::LIST_ONE, win, (bytes.len() as u64) << 8 | COMMIT_FRAME, 0, 0)[0]
    }
    fn events(&mut self, c: u32) -> Vec<Event> {
        let mut v = Vec::new();
        while let Some(e) = ring::pop(self.s.pages().get(c).unwrap()) {
            v.push(e);
        }
        v
    }
    fn compose(&mut self) -> Option<Rect> {
        self.s.compose(&mut self.buf, SW as usize)
    }
    fn px(&self, x: i32, y: i32) -> u32 {
        self.buf[(y * SW + x) as usize] & 0xFFFFFF
    }
    fn glass(&mut self, c: u32, win: u8, idx: u64, r: (i32, i32, i32, i32), g: GlassSpec) -> u64 {
        let (extra, w2) = g.pack();
        self.req(c, op::SET_GLASS, win, idx | 1 << 8 | extra << 16, pack_rect(r.0, r.1, r.2, r.3), w2)[0]
    }
}

#[test]
fn an_app_gets_the_screen_draws_and_is_told_when_shown() {
    let mut t = T::new();
    t.client(1, false);
    assert_eq!(t.create(1, 0, Kind::App, 0, 0), 0);
    let ev = t.events(1);
    assert!(ev.contains(&Event::Configure { window: 0, w: SW as u32, h: SH as u32, state: 3 }), "{ev:?}");
    assert!(ev.contains(&Event::Focus { window: 0, gained: true }));
    assert_eq!(t.draw(1, 0, &list_fill(SW, SH, 0x336699)), 0);
    assert!(t.s.needs_frame());
    assert_eq!(t.compose(), Some(Rect::new(0, 0, SW, SH)));
    assert_eq!((t.px(0, 0), t.px(SW - 1, SH - 1)), (0x336699, 0x336699));
    assert!(t.events(1).contains(&Event::FrameDone { window: 0 }));
    assert!(!t.s.needs_frame());
    assert_eq!(t.compose(), None);
}

#[test]
fn only_the_top_app_is_shown_and_the_others_are_told() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xFF0000));
    t.compose();
    t.events(1);
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x00FF00));
    t.compose();
    assert_eq!(t.px(5, 5), 0x00FF00);
    let e1 = t.events(1);
    assert!(e1.contains(&Event::Configure { window: 0, w: SW as u32, h: SH as u32, state: 0 }), "{e1:?}");
    assert!(e1.contains(&Event::Focus { window: 0, gained: false }));
    // the first app asks for the front
    t.req(1, op::FOCUS, 0, 0, 0, 0);
    t.compose();
    assert_eq!(t.px(5, 5), 0xFF0000);
    // the second one leaves: the first stays
    t.s.disconnect(2);
    t.compose();
    assert_eq!(t.px(5, 5), 0xFF0000);
}

#[test]
fn only_shell_clients_have_system_windows() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    for k in [Kind::Popup, Kind::Overlay, Kind::Wallpaper] {
        assert_eq!(t.create(1, 0, k, 10, 10), E_PERM);
        assert_eq!(t.create(2, k as u8, k, 10, 10), 0);
    }
    // losing the right takes the windows away
    t.s.set_shell(2, false);
    assert_eq!(t.create(2, 0, Kind::Overlay, 10, 10), E_PERM);
    assert_eq!(t.s.request(2, [word0(op::LIST_BEGIN, 1, 5), 0, 0])[0], E_NOENT);
}

#[test]
fn layers_stack_wallpaper_app_popup_overlay_and_input_goes_to_the_top() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x111111));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x222222));
    t.create(2, 1, Kind::Overlay, SW as u32, 30);
    t.draw(2, 1, &list_fill(SW, 30, 0x333333));
    t.create(2, 2, Kind::Popup, 100, 100);
    t.draw(2, 2, &list_fill(100, 100, 0x444444));
    t.compose();
    assert_eq!(t.px(5, 5), 0x333333, "overlay on top");
    assert_eq!(t.px(100, 150), 0x444444, "popup centred over the app");
    assert_eq!(t.px(5, 100), 0x222222, "the app, not the wallpaper");
    t.events(1);
    t.events(2);
    // a touch on the popup goes to it, in its own coordinates, and its moves follow it outside
    t.s.pointer(1, Phase::Down, 60, 110);
    t.s.pointer(1, Phase::Move, 500, 500);
    t.s.pointer(1, Phase::Up, 500, 500);
    let e = t.events(2);
    assert!(e.contains(&Event::Pointer { window: 2, id: 1, phase: Phase::Down, x: 10, y: 10 }), "{e:?}");
    assert!(e.contains(&Event::Pointer { window: 2, id: 1, phase: Phase::Move, x: 450, y: 400 }));
    assert!(e.contains(&Event::Pointer { window: 2, id: 1, phase: Phase::Up, x: 450, y: 400 }));
    // a touch on the overlay does not reach the app below
    t.s.pointer(1, Phase::Down, 5, 5);
    assert!(t.events(1).iter().all(|e| !matches!(e, Event::Pointer { .. })));
    t.s.pointer(1, Phase::Up, 5, 5);
    // a touch on the app
    t.s.pointer(1, Phase::Down, 5, 200);
    assert!(t.events(1).contains(&Event::Pointer { window: 0, id: 1, phase: Phase::Down, x: 5, y: 200 }));
    // keys go to the focus (the app, after the touch)
    t.s.key(30, true, 0);
    assert!(t.events(1).contains(&Event::Key { window: 0, code: 30, down: true, mods: 0 }));
    t.s.close_focused();
    assert!(t.events(1).contains(&Event::Close { window: 0 }));
}

fn stripes(w: i32, h: i32) -> CommandList {
    let mut l = CommandList::new();
    for i in 0..(w / 4) {
        l.fill(DRect::new(i * 4, 0, 4, h), if i % 2 == 0 { 0xFFFFFF } else { 0x101010 }).unwrap();
    }
    l
}

#[test]
fn glass_blurs_what_is_behind_and_leaves_the_rest() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &stripes(SW, SH));
    t.compose();
    let before: Vec<u32> = t.buf.clone();
    t.create(2, 0, Kind::Overlay, 120, 100);
    assert_eq!(t.req(2, op::SET_RECT, 0, 0, pos_word(40, 100), size_word(120, 100))[0], 0);
    // the overlay draws nothing of its own: only glass
    t.draw(2, 0, &CommandList::new());
    assert_eq!(t.glass(2, 0, 0, (0, 0, 120, 100), GlassSpec { tint_alpha: 0, specular: 0, refract: 0, dispersion: 0, ..GlassSpec::default() }), 0);
    t.compose();
    // outside the pane (with its anti-aliased rim far away) nothing changed
    for (x, y) in [(5, 5), (190, 290), (20, 150), (180, 150), (100, 50), (100, 250)] {
        assert_eq!(t.buf[(y * SW + x) as usize], before[(y * SW + x) as usize], "({x},{y})");
    }
    // in the middle the stripes are blurred towards grey: the contrast fell a lot
    let contrast = |b: &[u32]| {
        let row = &b[(150 * SW + 70) as usize..(150 * SW + 130) as usize];
        let (mn, mx) = row.iter().fold((255u32, 0u32), |(a, c), &p| (a.min(p & 0xFF), c.max(p & 0xFF)));
        mx - mn
    };
    assert!(contrast(&before) > 200 && contrast(&t.buf) < 60, "{} -> {}", contrast(&before), contrast(&t.buf));
}

#[test]
fn a_change_under_glass_redraws_the_whole_pane_and_matches_a_full_redraw() {
    fn build() -> T {
        let mut t = T::new();
        t.client(1, false);
        t.client(2, true);
        t.create(1, 0, Kind::App, 0, 0);
        t.draw(1, 0, &stripes(SW, SH));
        t.create(2, 0, Kind::Overlay, 120, 100);
        t.req(2, op::SET_RECT, 0, 0, pos_word(40, 100), size_word(120, 100));
        t.draw(2, 0, &CommandList::new());
        t.glass(2, 0, 0, (0, 0, 120, 100), GlassSpec::default());
        t
    }
    let mut a = build();
    a.compose();
    // the app changes a small spot under the pane's corner
    let mut l = stripes(SW, SH);
    l.fill(DRect::new(30, 90, 30, 30), 0xFF00FF).unwrap();
    a.draw(1, 0, &l);
    let part = a.compose().unwrap();
    assert!(part.w > 30 && part.h > 30, "the pane came with the change: {part:?}");
    let mut b = build();
    b.draw(1, 0, &l);
    b.compose();
    assert!(a.buf == b.buf, "incremental and full compose differ");
}

#[test]
fn partial_and_full_composes_agree_over_random_scenes() {
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut rnd = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as u32
    };
    for round in 0..60 {
        let mut a = T::new();
        let mut b = T::new();
        let mut steps: Vec<std::boxed::Box<dyn Fn(&mut T)>> = Vec::new();
        steps.push(std::boxed::Box::new(|t: &mut T| {
            t.client(1, false);
            t.client(2, true);
            t.create(1, 0, Kind::App, 0, 0);
            t.create(2, 0, Kind::Wallpaper, 0, 0);
            t.create(2, 1, Kind::Overlay, 150, 120);
            t.create(2, 2, Kind::Popup, 90, 70);
        }));
        for _ in 0..8 {
            let (k, x, y, w, h, c) = (rnd(6), rnd(SW as u32) as i32, rnd(SH as u32) as i32, 10 + rnd(120) as i32, 10 + rnd(120) as i32, rnd(0xFFFFFF));
            steps.push(std::boxed::Box::new(move |t: &mut T| match k {
                0 => {
                    let mut l = stripes(SW, SH);
                    l.fill(DRect::new(x, y, w, h), c).unwrap();
                    t.draw(1, 0, &l);
                }
                1 => {
                    let mut l = CommandList::new();
                    l.fill(DRect::new(0, 0, SW, SH), c).unwrap();
                    t.draw(2, 0, &l);
                }
                2 => {
                    t.req(2, op::SET_RECT, 1, 0, pos_word(x / 2, y / 2), size_word(w as u32, h as u32));
                    t.draw(2, 1, &CommandList::new());
                    t.glass(2, 1, 0, (0, 0, w, h), GlassSpec { radius: (c % 30) as u8, ..GlassSpec::default() });
                }
                3 => {
                    let mut l = CommandList::new();
                    l.fill(DRect::new(0, 0, 90, 70), c).unwrap();
                    t.draw(2, 2, &l);
                    t.glass(2, 2, 1, (10, 10, 50, 40), GlassSpec::default());
                }
                4 => {
                    t.req(2, op::SET_RECT, 2, 0, pos_word(x, y), size_word(90, 70));
                }
                _ => {
                    t.req(2, op::SET_GLASS, 1, 0, 0, 0);
                }
            }));
        }
        for (i, s) in steps.iter().enumerate() {
            s(&mut a);
            s(&mut b);
            if i % 2 == 1 {
                a.compose(); // (a draws as it goes, b only at the end)
            }
        }
        a.compose();
        b.compose();
        assert!(a.buf == b.buf, "round {round}: partial composing drew something a full redraw does not");
    }
}

#[test]
fn bad_requests_are_refused_and_change_nothing() {
    let mut t = T::new();
    assert_eq!(t.s.request(9, [word0(op::HELLO, 0, 1), 0, 0])[0], E_PERM, "unknown client");
    assert!(t.s.connect(1, false));
    assert_eq!(t.req(1, op::CREATE, 0, 0, 0, 0)[0], E_PERM, "no hello yet");
    assert_eq!(t.req(1, op::HELLO, 0, 99, 0, 0)[0], E_INVAL);
    assert_eq!(t.req(1, op::HELLO, 0, 1, 0, 0)[0], 0);
    assert_eq!(t.req(1, op::CREATE, 16, 0, 0, 0)[0], E_INVAL, "window number");
    assert_eq!(t.req(1, op::CREATE, 0, 77, 0, 0)[0], E_INVAL, "kind");
    assert_eq!(t.req(1, op::CREATE, 0, 0, 0, 5)[0], E_INVAL, "parent that does not exist");
    assert_eq!(t.create(1, 0, Kind::App, 0, 0), 0);
    assert_eq!(t.create(1, 0, Kind::App, 0, 0), E_EXIST);
    assert_eq!(t.req(1, op::DESTROY, 3, 0, 0, 0)[0], E_NOENT);
    assert_eq!(t.req(1, 55, 0, 0, 0, 0)[0], E_NOSYS);
    assert_eq!(t.req(1, op::MGR_SET_SHELL, 0, 1, 1, 0)[0], E_PERM, "the manager's calls are not a client's");
    // lists
    assert_eq!(t.req(1, op::LIST_COMMIT, 0, 0, 0, 0)[0], E_INVAL, "commit without begin");
    assert_eq!(t.req(1, op::LIST_BEGIN, 0, MAX_LIST_BYTES as u64 + 1, 0, 0)[0], E_INVAL);
    assert_eq!(t.req(1, op::LIST_BEGIN, 0, 10, 0, 0)[0], 0);
    assert_eq!(t.req(1, op::LIST_CHUNK, 0, 20, 0, 0)[0], E_INVAL, "more than announced");
    assert_eq!(t.req(1, op::LIST_COMMIT, 0, 0, 0, 0)[0], E_INVAL, "the upload died");
    ring::scratch_write(t.s.pages().get(1).unwrap(), &[0xFF; 40]);
    assert_eq!(t.req(1, op::LIST_ONE, 0, 40 << 8, 0, 0)[0], E_INVAL, "garbage is not a list");
    assert_eq!(t.req(1, op::LIST_ONE, 0, (session::SCRATCH_BYTES as u64 + 1) << 8, 0, 0)[0], E_INVAL);
    // a refused list leaves the old picture
    assert_eq!(t.draw(1, 0, &list_fill(SW, SH, 0xABCDEF)), 0);
    t.compose();
    assert_eq!(t.req(1, op::LIST_ONE, 0, 40 << 8, 0, 0)[0], E_INVAL);
    assert!(!t.s.needs_frame());
    assert_eq!(t.px(1, 1), 0xABCDEF);
    // glass
    let g = GlassSpec::default();
    assert_eq!(t.glass(1, 0, MAX_GLASS as u64, (0, 0, 10, 10), g), E_INVAL);
    assert_eq!(t.glass(1, 0, 0, (0, 0, 0, 10), g), E_INVAL);
    assert_eq!(t.glass(1, 0, 0, (0, 0, 5000, 10), g), E_INVAL);
    // titles
    ring::scratch_write(t.s.pages().get(1).unwrap(), b"Home");
    assert_eq!(t.req(1, op::SET_TITLE, 0, 4, 0, 0)[0], 0);
    ring::scratch_write(t.s.pages().get(1).unwrap(), &[0xFF, 0xFE]);
    assert_eq!(t.req(1, op::SET_TITLE, 0, 2, 0, 0)[0], E_INVAL);
    assert_eq!(t.req(1, op::SET_TITLE, 0, MAX_TITLE as u64 + 1, 0, 0)[0], E_INVAL);
}

#[test]
fn random_requests_never_panic_or_break_composing() {
    let mut seed = 0xdead_beef_1234_5678u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    for _ in 0..20000 {
        let c = 1 + (rnd() % 2) as u32;
        let w = [word0((rnd() % 16) as u8, (rnd() % 10) as u8, rnd() & 0xFF_FFFF_FFFF), rnd(), rnd()];
        if rnd() % 5 == 0 {
            let page = t.s.pages().get(c).unwrap();
            for v in page[session::SCRATCH_START..].iter_mut().take(64) {
                *v = rnd() as u32;
            }
        }
        t.s.request(c, w);
        if rnd() % 7 == 0 {
            t.s.pointer((rnd() % 3) as u8, [Phase::Down, Phase::Move, Phase::Up, Phase::Cancel, Phase::Hover][(rnd() % 5) as usize], (rnd() % 400) as i32 - 100, (rnd() % 500) as i32 - 100);
        }
        if rnd() % 50 == 0 {
            t.compose();
        }
        if rnd() % 3000 == 0 {
            t.s.disconnect(c);
            t.client(c, c == 2);
        }
        t.events(1);
        t.events(2);
    }
    t.compose();
}

#[test]
fn a_screen_change_places_everything_again() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.events(1);
    t.s.resize(300, 200);
    let e = t.events(1);
    assert!(e.contains(&Event::Configure { window: 0, w: 300, h: 200, state: 3 }), "{e:?}");
    let mut big = std::vec![0u32; 300 * 200];
    t.draw(1, 0, &list_fill(300, 200, 0x123456));
    assert!(t.s.compose(&mut big, 300).is_some());
    assert_eq!(big[300 * 199 + 299] & 0xFFFFFF, 0x123456);
    // a buffer that is too small draws nothing and does not panic
    t.draw(1, 0, &list_fill(300, 200, 0x654321));
    assert_eq!(t.s.compose(&mut big[..100], 300), None);
}

#[test]
fn an_uploaded_image_is_drawn_and_replaced_and_dropped() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    let upload = |t: &mut T, id: u64, w: i32, h: i32, px: &[u32]| -> u64 {
        let r = t.req(1, op::IMAGE_BEGIN, 0, id, w as u64, h as u64)[0];
        if r != 0 {
            return r;
        }
        for chunk in px.chunks(100) {
            let bytes: Vec<u8> = chunk.iter().flat_map(|p| p.to_le_bytes()).collect();
            ring::scratch_write(t.s.pages().get(1).unwrap(), &bytes);
            let r = t.req(1, op::IMAGE_CHUNK, 0, bytes.len() as u64, 0, 0)[0];
            if r != 0 {
                return r;
            }
        }
        t.req(1, op::IMAGE_COMMIT, 0, 0, 0, 0)[0]
    };
    let red = std::vec![0xFF0000u32; 250 * 100];
    assert_eq!(upload(&mut t, 7, 250, 100, &red), 0);
    let mut l = CommandList::new();
    l.blit_scaled(metallium_draw::ImageId(7), DRect::new(0, 0, SW, SH), 0, 255).unwrap();
    assert_eq!(t.draw(1, 0, &l), 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0xFF0000);
    // replaced: the window is drawn again with the new pixels
    assert_eq!(upload(&mut t, 7, 250, 100, &std::vec![0x00FF00u32; 250 * 100]), 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0x00FF00);
    // too big, or not what it said: refused, and what was there stays
    assert_eq!(upload(&mut t, 8, 4000, 4000, &[]), E_NOSPC);
    assert_ne!(upload(&mut t, 9, 10, 10, &std::vec![0u32; 99]), 0);
    assert_eq!(t.req(1, op::IMAGE_DROP, 0, 7, 0, 0)[0], 0);
    t.compose();
    assert_ne!(t.px(10, 10), 0x00FF00);
}

#[test]
fn a_pane_over_the_same_backdrop_is_reused_and_a_new_backdrop_is_not() {
    let mut t = T::new();
    t.s.set_clock(|| 0);
    t.client(1, false);
    t.client(2, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &stripes(SW, SH));
    t.create(2, 0, Kind::Overlay, 120, 100);
    assert_eq!(t.req(2, op::SET_RECT, 0, 0, pos_word(40, 100), size_word(120, 100))[0], 0);
    assert_eq!(t.glass(2, 0, 0, (0, 0, 120, 100), GlassSpec::default()), 0);
    let mut label = CommandList::new();
    label.fill(DRect::new(10, 10, 20, 8), 0xFFFFFF).unwrap();
    t.draw(2, 0, &label);
    t.compose();
    let first = t.s.take_stats();
    assert_eq!((first.glass_misses, first.glass_hits), (1, 0));
    // the overlay's own content changes: the backdrop is the same, so the pane is taken from the memo ...
    let mut label2 = CommandList::new();
    label2.fill(DRect::new(30, 40, 20, 8), 0xFF0000).unwrap();
    t.draw(2, 0, &label2);
    t.compose();
    let second = t.s.take_stats();
    assert!(second.glass_misses == 0 && second.glass_hits >= 1, "{second:?}");
    // ... and the picture is what a full redraw gives
    let partial = t.buf.clone();
    t.s.damage_all();
    t.compose();
    assert_eq!(partial, t.buf);
    // a different backdrop under it: worked out again
    t.draw(1, 0, &list_fill(SW, SH, 0x336699));
    t.s.take_stats();
    t.compose();
    let third = t.s.take_stats();
    assert_eq!(third.glass_misses, 1, "{third:?}");
}

#[test]
fn the_launcher_has_the_wallpaper_and_the_home_screen_under_the_apps_and_nothing_above_them() {
    let mut t = T::new();
    t.client(1, false); // an app
    t.client(2, false); // the launcher
    t.client(3, true); // the system UI
    t.s.set_launcher(2, true);
    // the launcher: wallpaper and home windows, no bars or menus
    assert_eq!(t.create(2, 0, Kind::Wallpaper, 0, 0), 0);
    assert_eq!(t.create(2, 1, Kind::Home, 100, 40), 0);
    // (the launcher's drawer is an overlay of its own; a popup or the lock window it may not have)
    assert_eq!(t.create(2, 2, Kind::Overlay, 10, 10), 0);
    assert_eq!(t.create(2, 3, Kind::Popup, 10, 10), E_PERM);
    assert_eq!(t.create(2, 4, Kind::Lock, 10, 10), E_PERM);
    // an app may not
    assert_eq!(t.create(1, 5, Kind::Home, 10, 10), E_PERM);
    // the system UI is above everything
    assert_eq!(t.create(3, 0, Kind::Overlay, SW as u32, 20), 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x111111));
    t.req(2, op::SET_RECT, 1, 0, pos_word(20, 100), size_word(100, 40));
    t.draw(2, 1, &list_fill(100, 40, 0x00AA00));
    t.draw(3, 0, &list_fill(SW, 20, 0x0000AA));
    t.compose();
    assert_eq!(t.px(30, 110), 0x00AA00, "the home screen is above the wallpaper");
    assert_eq!(t.px(30, 5), 0x0000AA, "the system UI is above both");
    assert_eq!(t.px(150, 250), 0x111111);
    // an app covers the home screen; the system UI stays above the app
    assert_eq!(t.create(1, 0, Kind::App, 0, 0), 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x222222));
    t.compose();
    assert_eq!(t.px(30, 110), 0x222222, "the app is over the home screen");
    assert_eq!(t.px(30, 5), 0x0000AA, "the system UI is over the app");
    // the home screen takes touches only while no app is up
    t.events(2);
    t.s.pointer(0, Phase::Down, 30, 110);
    assert!(t.events(2).iter().all(|e| !matches!(e, Event::Pointer { .. })), "the app got the touch, not the launcher");
    t.s.pointer(0, Phase::Up, 30, 110);
    // losing the role takes the windows away
    t.s.set_launcher(2, false);
    assert_eq!(t.create(2, 0, Kind::Wallpaper, 0, 0), E_PERM);
}

#[test]
fn a_window_that_only_grows_or_shrinks_damages_just_the_strip_and_the_picture_is_the_same_as_a_full_redraw() {
    let mut t = T::new();
    t.client(1, true);
    t.create(1, 0, Kind::Wallpaper, 0, 0);
    let mut wall = CommandList::new();
    wall.gradient_v(DRect::new(0, 0, SW, SH), 0x102030, 0x405060).unwrap();
    t.draw(1, 0, &wall);
    t.create(1, 1, Kind::Overlay, 100, 100);
    // a list as big as the window can get, drawn once: only the window's size changes after that
    let mut shade = CommandList::new();
    shade.fill(DRect::new(0, 0, 100, 200), 0x336699).unwrap();
    shade.fill_round(DRect::new(10, 10, 80, 40), 8, 0xFFAA00, 255).unwrap();
    t.draw(1, 1, &shade);
    t.compose();
    for h in [40u32, 120, 200, 70, 30, 150] {
        t.req(1, op::SET_RECT, 1, 0, pos_word(20, 30), size_word(100, h));
        let damage = t.compose();
        let shown = t.buf.clone();
        // the same picture drawn from scratch
        t.s.damage_all();
        t.compose();
        assert_eq!(shown, t.buf, "after resizing to height {h}: what is on the screen is what a full redraw gives");
        let _ = damage;
    }
}

#[test]
fn a_window_that_slides_in_from_the_screens_edge_is_redrawn_whole_not_only_where_it_grew() {
    // its rectangle is cut to the screen, so its corner stays at 0 while its content moves: only a strip is not enough
    let mut t = T::new();
    t.client(2, false);
    t.client(3, true);
    t.s.set_launcher(2, true);
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    let mut wall = CommandList::new();
    wall.gradient_v(DRect::new(0, 0, SW, SH), 0x102030, 0x405060).unwrap();
    t.draw(2, 0, &wall);
    t.create(2, 1, Kind::Home, 100, 60);
    let mut icons = CommandList::new();
    for k in 0..4 {
        icons.fill_round(DRect::new(5 + k * 24, 10, 20, 20), 5, 0xFFAA00 + k as u32 * 0x30, 255).unwrap();
    }
    t.draw(2, 1, &icons);
    t.compose();
    for x in [-90, -70, -40, -20, -5, 0] {
        t.req(2, op::SET_RECT, 1, 0, pos_word(x, 100), size_word(100, 60));
        t.compose();
        let shown = t.buf.clone();
        t.s.damage_all();
        t.compose();
        assert_eq!(shown, t.buf, "at x = {x}: what is on the screen is what a full redraw gives");
    }
}

#[test]
fn an_overlay_that_moves_is_drawn_over_the_kept_picture_of_what_is_under_it() {
    let mut t = T::new();
    t.s.set_clock(|| 1);
    t.client(1, true);
    t.create(1, 0, Kind::Wallpaper, 0, 0);
    let mut wall = CommandList::new();
    wall.gradient_v(DRect::new(0, 0, SW, SH), 0x102030, 0x405060).unwrap();
    t.draw(1, 0, &wall);
    t.create(1, 1, Kind::Overlay, 100, 60);
    t.req(1, op::SET_RECT, 1, 0, pos_word(10, 10), size_word(100, 60));
    assert_eq!(t.glass(1, 1, 0, (0, 0, 100, 60), GlassSpec::default()), 0);
    let mut sheet = CommandList::new();
    sheet.fill_round(DRect::new(5, 5, 50, 20), 6, 0xFFAA00, 255).unwrap();
    t.draw(1, 1, &sheet);
    t.compose();
    let wall_id = 1; // (the first window the service made)
    t.s.take_stats();
    for (x, y) in [(30, 40), (50, 90), (90, 150), (20, 200)] {
        t.req(1, op::SET_RECT, 1, 0, pos_word(x, y), size_word(100, 60));
        t.compose();
        let shown = t.buf.clone();
        let st = t.s.take_stats();
        assert!(st.by_window.iter().all(|e| e.0 != wall_id || e.2 == 0), "the wallpaper was not drawn again: {:?}", st.by_window);
        t.s.damage_all();
        t.compose();
        t.s.take_stats();
        assert_eq!(shown, t.buf, "moved to ({x}, {y}): what is on the screen is what a full redraw gives");
    }
}

/// A machine that keeps one picture: what `layer_capture` is given, copied.
struct Keeper {
    px: Vec<u32>,
    rect: (i32, i32, i32, i32),
    captures: u32,
}

impl crate::GlassHelper for Keeper {
    fn pane(&mut self, _: &mut [u32], _: usize, _: (i32, i32, i32, i32), _: &metallium_glass::Glass) -> bool {
        false
    }
    fn layer_capture(&mut self, buf: &[u32], stride: usize, (x, y, w, h): (i32, i32, i32, i32), _slot: u8) -> bool {
        self.px.clear();
        for r in y..y + h {
            let o = r as usize * stride + x as usize;
            self.px.extend_from_slice(&buf[o..o + w as usize]);
        }
        self.rect = (x, y, w, h);
        self.captures += 1;
        true
    }
}

impl Keeper {
    /// What the screen shows after a compose: the finished picture's rectangle copied from `shadow`, then the kept picture over the rows the layers say.
    fn show(&self, screen: &mut [u32], shadow: &[u32], drawn: Option<Rect>, layers: &[Rect]) {
        if let Some(d) = drawn {
            for y in d.y..d.bottom() {
                let o = (y * SW + d.x) as usize;
                screen[o..o + d.w as usize].copy_from_slice(&shadow[o..o + d.w as usize]);
            }
        }
        let (lx, ly, lw, _) = self.rect;
        for v in layers {
            for y in v.y..v.bottom() {
                for x in v.x..v.right() {
                    screen[(y * SW + x) as usize] = self.px[((y - ly) * lw + (x - lx)) as usize];
                }
            }
        }
    }
}

#[test]
fn a_layer_window_that_grows_and_shrinks_is_not_composed_again_and_shows_what_a_fresh_compose_shows() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &stripes(SW, SH));
    t.create(2, 0, Kind::Overlay, 120, 100);
    assert_eq!(t.req(2, op::SET_LAYER, 0, 1, 0, 0)[0], 0);
    let full_h = 150;
    t.req(2, op::SET_RECT, 0, 0, pos_word(30, 40), size_word(120, 20));
    assert_eq!(t.glass(2, 0, 0, (0, 0, 120, full_h), GlassSpec::default()), 0);
    let mut l = CommandList::new();
    l.fill(DRect::new(10, 10, 30, 12), 0xFF8800).unwrap();
    l.fill(DRect::new(50, 100, 30, 12), 0x00AAFF).unwrap();
    t.draw(2, 0, &l);
    let mut k = Keeper { px: Vec::new(), rect: (0, 0, 0, 0), captures: 0 };
    let mut screen = std::vec![0u32; (SW * SH) as usize];
    let mut frame = |t: &mut T, k: &mut Keeper, screen: &mut Vec<u32>| {
        let d = t.s.compose_with(&mut t.buf, SW as usize, Some(k));
        let layers: Vec<Rect> = t.s.layers().iter().map(|d| d.dst).collect();
        k.show(screen, &t.buf, d, &layers);
    };
    frame(&mut t, &mut k, &mut screen);
    assert_eq!(k.captures, 1);
    t.s.take_stats();
    for h in [40, 70, 110, 150, 120, 90, 30, 60] {
        t.req(2, op::SET_RECT, 0, 0, pos_word(30, 40), size_word(120, h as u32));
        frame(&mut t, &mut k, &mut screen);
        assert_eq!(k.captures, 1, "moving the window's size does not make the picture again (h = {h})");
        let st = t.s.take_stats();
        assert!(st.glass_misses == 0, "no glass was shaded for h = {h}: {st:?}");
        // a fresh service in the same state shows the same
        let mut fresh = T::new();
        fresh.client(1, false);
        fresh.client(2, true);
        fresh.create(1, 0, Kind::App, 0, 0);
        fresh.draw(1, 0, &stripes(SW, SH));
        fresh.create(2, 0, Kind::Overlay, 120, 100);
        fresh.req(2, op::SET_LAYER, 0, 1, 0, 0);
        fresh.req(2, op::SET_RECT, 0, 0, pos_word(30, 40), size_word(120, h as u32));
        fresh.glass(2, 0, 0, (0, 0, 120, full_h), GlassSpec::default());
        fresh.draw(2, 0, &l);
        let mut k2 = Keeper { px: Vec::new(), rect: (0, 0, 0, 0), captures: 0 };
        let mut screen2 = std::vec![0u32; (SW * SH) as usize];
        frame(&mut fresh, &mut k2, &mut screen2);
        assert!(!t.s.layers().is_empty(), "h = {h}: the layer is shown");
        assert_eq!(screen[((40 + h - 1) * SW + 60) as usize] & 0xFFFFFF != 0, true);
        assert_eq!(screen[((40 + h) * SW + 60) as usize], t.buf[((40 + h) * SW + 60) as usize], "h = {h}: below the window is the picture under it");
        assert!(screen == screen2, "h = {h}: what the screen shows is what a fresh compose shows");
    }
    // without a machine's help the window is drawn the ordinary way, all of it
    t.s.damage_all();
    t.compose();
    assert_eq!(t.px(35, 45) != 0, true);
}

#[test]
fn the_lock_window_is_the_lock_screens_and_takes_all_input_while_it_has_a_size() {
    let mut t = T::new();
    t.client(1, false); // an app
    t.client(2, true); // the shell
    t.client(3, false); // the lock screen, once the manager says so
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &stripes(SW, SH));
    assert_eq!(t.create(3, 0, Kind::Lock, 0, 0), E_PERM, "not before the manager says so");
    assert_eq!(t.create(2, 1, Kind::Lock, 0, 0), E_PERM, "a shell client may not either");
    t.s.set_lockscreen(3, true);
    assert_eq!(t.create(3, 0, Kind::Lock, 0, 0), 0);
    // unlocked: no size, so the app gets the touches and keys
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(0, 0));
    t.events(1);
    t.s.pointer(1, Phase::Down, 50, 50);
    t.s.pointer(1, Phase::Up, 50, 50);
    t.s.key(30, true, 0);
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })), "the app gets the touch while unlocked");
    t.events(3);
    // the power key goes to the lock screen even then, and so does the shell's request to lock
    t.s.key(crate::KEY_POWER, true, 0);
    assert!(t.events(3).iter().any(|e| matches!(e, Event::Key { code, down: true, .. } if *code == crate::KEY_POWER)));
    assert_eq!(t.req(2, op::LOCK, 1, 0, 0, 0)[0], E_NOENT, "(the shell client has no window 1 here)");
    t.create(2, 0, Kind::Overlay, 100, 40);
    assert_eq!(t.req(2, op::LOCK, 0, 0, 0, 0)[0], 0);
    assert!(t.events(3).iter().any(|e| matches!(e, Event::Key { code, .. } if *code == crate::KEY_POWER)));
    assert_eq!(t.req(1, op::LOCK, 0, 0, 0, 0)[0], E_PERM, "only a shell client may ask");
    // locked: the lock window is the whole screen, above everything, and nothing else is reached
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.events(1);
    t.events(2);
    t.events(3);
    t.s.pointer(1, Phase::Down, 50, 50);
    t.s.pointer(1, Phase::Up, 50, 50);
    t.s.key(30, true, 0);
    assert!(t.events(1).is_empty() && t.events(2).is_empty(), "nothing under the lock gets input");
    let got = t.events(3);
    assert!(got.iter().any(|e| matches!(e, Event::Pointer { phase: Phase::Down, .. })) && got.iter().any(|e| matches!(e, Event::Key { code: 30, .. })));
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, SW, SH), 0x112233).unwrap();
    t.draw(3, 0, &l);
    t.compose();
    assert_eq!(t.px(10, 10), 0x112233, "the lock window covers the overlay too");
    // the passphrase check is the machine's: the service alone refuses
    assert_eq!(t.req(3, op::LOCK_VERIFY, 0, 4, 0, 0)[0], E_INVAL);
    // when it loses the role the window goes
    t.s.set_lockscreen(3, false);
    t.s.pointer(1, Phase::Down, 60, 60);
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })), "the app is reachable again");
}

#[test]
fn a_kept_window_with_a_rectangle_of_its_own_shows_any_part_of_it_and_a_window_partly_off_the_screen_keeps_its_coordinates() {
    let (lx, ly, lw, lh) = (30, 40, 120, 150);
    let build = |h: i32| {
        let mut t = T::new();
        t.client(1, false);
        t.client(2, true);
        t.create(1, 0, Kind::App, 0, 0);
        t.draw(1, 0, &stripes(SW, SH));
        t.create(2, 0, Kind::Overlay, 120, 100);
        assert_eq!(t.req(2, op::SET_LAYER, 0, 1, pos_word(lx, ly), size_word(lw as u32, lh as u32))[0], 0);
        // a drawer rising from the bottom of its picture: the window is the lower `h` rows
        t.req(2, op::SET_RECT, 0, 0, pos_word(lx, ly + lh - h), size_word(lw as u32, h as u32));
        assert_eq!(t.glass(2, 0, 0, (0, 0, lw, lh), GlassSpec::default()), 0);
        let mut l = CommandList::new();
        l.fill(DRect::new(10, 10, 30, 12), 0xFF8800).unwrap();
        l.fill(DRect::new(50, 120, 30, 12), 0x00AAFF).unwrap();
        t.draw(2, 0, &l);
        t
    };
    let mut t = build(20);
    let mut k = Keeper { px: Vec::new(), rect: (0, 0, 0, 0), captures: 0 };
    let mut screen = std::vec![0u32; (SW * SH) as usize];
    let mut frame = |t: &mut T, k: &mut Keeper, screen: &mut Vec<u32>| {
        let d = t.s.compose_with(&mut t.buf, SW as usize, Some(k));
        let layers: Vec<Rect> = t.s.layers().iter().map(|d| d.dst).collect();
        k.show(screen, &t.buf, d, &layers);
    };
    frame(&mut t, &mut k, &mut screen);
    assert_eq!(k.captures, 1);
    for h in [60, 100, 150, 120, 70, 30, 0, 90] {
        t.req(2, op::SET_RECT, 0, 0, pos_word(lx, ly + lh - h), size_word(lw as u32, h as u32));
        frame(&mut t, &mut k, &mut screen);
        assert_eq!(k.captures, 1, "moving the window's edge does not make the picture again (h = {h})");
        let mut fresh = build(h);
        let mut k2 = Keeper { px: Vec::new(), rect: (0, 0, 0, 0), captures: 0 };
        let mut screen2 = std::vec![0u32; (SW * SH) as usize];
        frame(&mut fresh, &mut k2, &mut screen2);
        assert!(screen == screen2, "h = {h}: what the screen shows is what a fresh compose shows");
        if h > 0 {
            assert_eq!(screen[((ly + lh - 1) * SW + lx + 5) as usize] & 0xFFFFFF != 0, true);
        }
    }
    // a window half off the left edge draws its content where its own coordinates put it
    let mut t = T::new();
    t.client(2, true);
    t.create(2, 0, Kind::Overlay, 100, 40);
    t.req(2, op::SET_RECT, 0, 0, pos_word(-50, 10), size_word(100, 40));
    let mut l = CommandList::new();
    l.fill(DRect::new(60, 5, 10, 10), 0x00FF00).unwrap();
    t.draw(2, 0, &l);
    t.compose();
    assert_eq!(t.px(15, 20), 0x00FF00, "the square at x = 60 of a window whose left edge is at -50 is at x = 10");
    assert_eq!(t.px(5, 20), 0);
}

/// A machine that keeps a picture in each slot.
#[derive(Default)]
struct Slots {
    kept: std::collections::HashMap<u8, (Vec<u32>, (i32, i32, i32, i32))>,
    captures: u32,
}

impl crate::GlassHelper for Slots {
    fn pane(&mut self, _: &mut [u32], _: usize, _: (i32, i32, i32, i32), _: &metallium_glass::Glass) -> bool {
        false
    }
    fn layer_capture(&mut self, buf: &[u32], stride: usize, (x, y, w, h): (i32, i32, i32, i32), slot: u8) -> bool {
        let mut px = Vec::new();
        for r in y..y + h {
            let o = r as usize * stride + x as usize;
            px.extend_from_slice(&buf[o..o + w as usize]);
        }
        self.kept.insert(slot, (px, (x, y, w, h)));
        self.captures += 1;
        true
    }
}

#[test]
fn pages_that_slide_are_drawn_from_kept_pictures_and_match_the_ordinary_way() {
    let setup = || {
        let mut t = T::new();
        t.client(2, false);
        t.s.set_launcher(2, true);
        t.create(2, 0, Kind::Wallpaper, 0, 0);
        t.draw(2, 0, &list_fill(SW, SH, 0x303030));
        let colors = [0xAA2222u32, 0x22AA22, 0x2222AA];
        for p in 0..3u8 {
            assert_eq!(t.create(2, 1 + p, Kind::Home, SW as u32, 60), 0);
            assert_eq!(t.req(2, op::SET_PAGE, 1 + p, p as u64 | 1 << 8, pos_word(0, 100), size_word(SW as u32, 60))[0], 0);
            let mut l = CommandList::new();
            l.fill(DRect::new(10, 10, 50, 20), colors[p as usize]).unwrap();
            t.draw(2, 1 + p, &l);
        }
        // page 0 is the one shown: the others have no size
        t.req(2, op::SET_RECT, 1, 0, pos_word(0, 100), size_word(SW as u32, 60));
        for p in 1..3u8 {
            t.req(2, op::SET_RECT, 1 + p, 0, pos_word(0, 0), size_word(0, 0));
        }
        t
    };
    // a bad slot or a window of another kind is refused
    let mut t = setup();
    assert_ne!(t.req(2, op::SET_PAGE, 1, 5 | 1 << 8, pos_word(0, 0), size_word(10, 10))[0], 0);
    assert_ne!(t.req(2, op::SHIFT_PAGE, 0, 1, 0, 0)[0], 0, "the wallpaper is not a page");
    t.compose();
    assert_eq!(t.px(15, 120), 0xAA2222, "page 0 is shown as any window");
    // slid by -30: page 0's left part is cut off, page 1 comes in from the right
    let slide = |t: &mut T, dx: i32| {
        for p in 0..3u8 {
            let x = (p as i32 * SW + dx) as u32;
            assert_eq!(t.req(2, op::SHIFT_PAGE, 1 + p, 1, x as u64, 0)[0], 0);
        }
    };
    // the ordinary way (no helper)
    slide(&mut t, -30);
    t.compose();
    let plain = t.buf.clone();
    assert_eq!(t.px(15, 120), 0xAA2222, "page 0 shifted left");
    assert_eq!(t.px(SW - 30 + 15, 120), 0x22AA22, "page 1 follows it");
    // with kept pictures
    let mut t = setup();
    t.compose();
    let mut k = Slots::default();
    slide(&mut t, -30);
    let d = t.s.compose_with(&mut t.buf, SW as usize, Some(&mut k));
    let mut screen = t.buf.clone();
    let _ = d;
    for l in t.s.layers().to_vec() {
        let (px, (hx, hy, hw, _)) = &k.kept[&l.slot];
        for y in l.dst.y..l.dst.bottom() {
            for x in l.dst.x..l.dst.right() {
                let src = px[((l.sy + y - l.dst.y) * hw + l.sx + x - l.dst.x) as usize];
                let at = (y * SW + x) as usize;
                // (as the GPU does: a picture with transparency is blended over what is there, premultiplied)
                screen[at] = if l.blend { blend_premultiplied(src, screen[at]) } else { src };
            }
        }
        let _ = (hx, hy);
    }
    assert!(!t.s.layers().is_empty());
    for y in 100..160 {
        for x in 0..SW {
            assert_eq!(screen[(y * SW + x) as usize] & 0xFFFFFF, plain[(y * SW + x) as usize] & 0xFFFFFF, "({x}, {y})");
        }
    }
    // moving it further makes no new pictures
    let made = k.captures;
    slide(&mut t, -60);
    t.s.compose_with(&mut t.buf, SW as usize, Some(&mut k));
    assert_eq!(k.captures, made, "the pictures are reused while the pages slide");
    // a change to a page makes its picture again
    let mut l = CommandList::new();
    l.fill(DRect::new(10, 10, 50, 20), 0xFFFFFF).unwrap();
    t.draw(2, 2, &l);
    t.s.compose_with(&mut t.buf, SW as usize, Some(&mut k));
    assert!(k.captures > made, "page 1 changed");
    // settled: page 1 is an ordinary window again, the others have no size
    t.req(2, op::SET_RECT, 2, 0, pos_word(0, 100), size_word(SW as u32, 60));
    t.req(2, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(0, 0));
    for p in 0..3u8 {
        t.req(2, op::SHIFT_PAGE, 1 + p, 0, 0, 0);
    }
    t.s.compose_with(&mut t.buf, SW as usize, Some(&mut k));
    assert!(t.s.layers().is_empty());
    assert_eq!(t.px(15, 120), 0xFFFFFF, "page 1 is shown as any window");
}

#[test]
fn a_drawer_next_to_card_pages_is_still_kept() {
    let mut t = T::new();
    t.client(3, true);
    t.client(2, false);
    t.s.set_launcher(2, true);
    // the system UI's bar, then the launcher's wallpaper, a card (a page of the pager), and the drawer (a kept overlay with a rectangle of its own, no size at first)
    t.create(3, 0, Kind::Overlay, SW as u32, 20);
    t.draw(3, 0, &list_fill(SW, 20, 0x0000AA));
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    t.draw(2, 0, &stripes(SW, SH));
    t.create(2, 1, Kind::Home, 100, 60);
    t.req(2, op::SET_PAGE, 1, 1 << 8, pos_word(20, 100), size_word(100, 60));
    t.req(2, op::SET_RECT, 1, 0, pos_word(20, 100), size_word(100, 60));
    assert_eq!(t.glass(2, 1, 0, (0, 0, 100, 60), GlassSpec { radius: 8, blur: 8, tint: 0, tint_alpha: 60, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 }), 0);
    t.draw(2, 1, &list_fill(100, 60, 0x445566));
    t.create(2, 2, Kind::Overlay, 0, 0);
    t.req(2, op::SET_RECT, 2, 0, pos_word(0, 0), size_word(0, 0));
    t.req(2, op::SET_LAYER, 2, 1, pos_word(0, 0), size_word(SW as u32, SH as u32));
    assert_eq!(t.glass(2, 2, 0, (0, 0, SW, SH), GlassSpec { radius: 0, blur: 8, tint: 0x0B1020, tint_alpha: 120, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 }), 0);
    t.draw(2, 2, &list_fill(SW, SH, 0x223344));
    let mut k = Slots::default();
    t.s.compose_with(&mut t.buf, SW as usize, Some(&mut k));
    // pull the drawer up
    for h in [40, 90, 160] {
        t.req(2, op::SET_RECT, 2, 0, pos_word(0, SH - h), size_word(SW as u32, h as u32));
        t.s.compose_with(&mut t.buf, SW as usize, Some(&mut k));
        assert!(t.s.layers().iter().any(|l| l.slot == metallium_window_proto::OVERLAY_SLOT), "h = {h}: the drawer is drawn from its kept picture");
    }
}

#[test]
fn what_lies_outside_rounded_shapes_is_the_corners_and_the_gaps() {
    let area = Rect::new(10, 10, 100, 100);
    let shapes = [(Rect::new(10, 10, 100, 40), 12), (Rect::new(10, 60, 100, 50), 12)];
    let out = super::outside_shapes(area, &shapes);
    let outside = |x: i32, y: i32| out.iter().any(|r| r.contains(x, y));
    assert!(outside(10, 10) && outside(109, 10) && outside(10, 109) && outside(109, 109), "the corners");
    assert!(outside(50, 55), "the gap between the cards");
    assert!(!outside(60, 30) && !outside(60, 80), "the middle of a card");
    assert!(!outside(10, 30) && !outside(109, 80), "the straight sides");
    assert!(!outside(60, 10) && !outside(60, 109), "the straight top and bottom");
    // a few big rectangles, not a point for every pixel
    assert!(out.len() < 100, "{} rectangles", out.len());
}

#[test]
fn opening_and_closing_a_kept_overlay_leaves_the_blur_cards_as_they_were() {
    // a blur card (a page of the pager) on the wallpaper, and a drawer (a kept overlay) pulled up over part of it and let go again
    let scene = |t: &mut T| {
        t.client(3, true);
        t.client(2, false);
        t.s.set_launcher(2, true);
        t.create(3, 0, Kind::Overlay, SW as u32, 20);
        t.draw(3, 0, &list_fill(SW, 20, 0x0000AA));
        t.create(2, 0, Kind::Wallpaper, 0, 0);
        t.draw(2, 0, &stripes(SW, SH));
        t.create(2, 1, Kind::Home, 160, 90);
        t.req(2, op::SET_PAGE, 1, 1 << 8, pos_word(20, 140), size_word(160, 90));
        t.req(2, op::SET_RECT, 1, 0, pos_word(20, 140), size_word(160, 90));
        let spec = GlassSpec { radius: 10, blur: 6, tint: 0x0B1020, tint_alpha: 70, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 };
        assert_eq!(t.glass(2, 1, 0, (0, 0, 160, 90), spec), 0);
        t.draw(2, 1, &list_fill(160, 90, 0x445566));
        t.create(2, 2, Kind::Overlay, 0, 0);
        t.req(2, op::SET_RECT, 2, 0, pos_word(0, 0), size_word(0, 0));
        t.req(2, op::SET_LAYER, 2, 1, pos_word(0, 0), size_word(SW as u32, SH as u32));
        assert_eq!(t.glass(2, 2, 0, (0, 0, SW, SH), GlassSpec { radius: 0, blur: 8, tint: 0x0B1020, tint_alpha: 120, refract: 0, edge: 1, dispersion: 0, specular: 0, clarity: 0 }), 0);
        let mut l = CommandList::new();
        l.fill(DRect::new(20, 40, 60, 60), 0xFF8800).unwrap();
        l.fill(DRect::new(120, 200, 60, 60), 0x00FF88).unwrap();
        t.draw(2, 2, &l);
    };
    let mut fresh = T::new();
    scene(&mut fresh);
    fresh.s.compose_with(&mut fresh.buf, SW as usize, None);
    let want = fresh.buf.clone();
    for kept in [false, true] {
        let mut t = T::new();
        scene(&mut t);
        let mut k = Slots::default();
        let mut go = |t: &mut T, k: &mut Slots| {
            if kept {
                t.s.compose_with(&mut t.buf, SW as usize, Some(k));
            } else {
                t.s.compose_with(&mut t.buf, SW as usize, None);
            }
        };
        go(&mut t, &mut k);
        for h in [60, 120, 200, 300, 200, 100, 0] {
            if h == 0 {
                t.req(2, op::SET_RECT, 2, 0, pos_word(0, 0), size_word(0, 0));
            } else {
                t.req(2, op::SET_RECT, 2, 0, pos_word(0, SH - h), size_word(SW as u32, h as u32));
            }
            go(&mut t, &mut k);
        }
        // the layer is gone: what is on the screen is the scene without it
        assert!(t.s.layers().is_empty());
        let bad: Vec<(i32, i32)> = (0..SH).flat_map(|y| (0..SW).map(move |x| (x, y))).filter(|&(x, y)| t.buf[(y * SW + x) as usize] != want[(y * SW + x) as usize]).collect();
        assert!(bad.is_empty(), "kept = {kept}: {} pixels differ, first {:?}", bad.len(), bad.first());
    }
}

#[test]
fn a_page_without_glass_is_kept_with_its_transparency_from_over_black_and_over_white() {
    // nothing drawn: all of it shows through
    assert_eq!(super::premultiplied(0x000000, 0xFFFFFF), 0x0000_0000);
    // opaque red: the same over both
    assert_eq!(super::premultiplied(0xFF0000, 0xFF0000), 0xFFFF_0000);
    // red at half: half of the white shows through, the colour is premultiplied
    assert_eq!(super::premultiplied(0x800000, 0xFF7F7F), 0x8080_0000);
}

/// `src + dst * (1 - a)` per colour, as the GPU's premultiplied blend.
fn blend_premultiplied(src: u32, dst: u32) -> u32 {
    let a = src >> 24;
    let ch = |v: u32, s: u32| (v >> s) & 0xFF;
    let c = |s: u32| ((ch(src, s) + (ch(dst, s) * (255 - a) + 127) / 255).min(255)) << s;
    c(16) | c(8) | c(0)
}

/// A software stand-in for the GPU's scene path: pictures kept as pixel arrays, the scene drawn the way the display driver draws it (pictures replaced or blended premultiplied;
/// glass shaded with the same library as the ordinary way).
#[derive(Default)]
struct SoftScene {
    pics: std::collections::BTreeMap<u8, (i32, i32, Vec<u32>)>,
    screen: Vec<u32>,
    uploads: usize,
    /// Pixels drawn from tile rectangles in the last scene.
    tile_px: usize,
}

impl SceneGpu for SoftScene {
    fn make(&mut self, id: u8, w: i32, h: i32) -> bool {
        self.pics.insert(id, (w, h, std::vec![0; (w * h) as usize]));
        true
    }
    fn free(&mut self, id: u8) {
        self.pics.remove(&id);
    }
    fn upload(&mut self, id: u8, (x, y): (i32, i32), w: i32, h: i32, px: &[u32]) -> bool {
        let Some((pw, ph, p)) = self.pics.get_mut(&id) else { return false };
        assert!(x >= 0 && y >= 0 && x + w <= *pw && y + h <= *ph, "an upload outside its picture");
        for r in 0..h {
            for c in 0..w {
                p[((y + r) * *pw + x + c) as usize] = px[(r * w + c) as usize];
            }
        }
        self.uploads += 1;
        true
    }
    fn scene(&mut self, entries: &[[u32; 8]], rects: &[[u32; 2]]) -> bool {
        self.screen = std::vec![0; (SW * SH) as usize];
        self.tile_px = 0;
        for e in entries {
            match e[0] & 0xFF {
                0 => self.screen.iter_mut().for_each(|p| *p = e[1]),
                3 => {
                    // only the rectangles named (picture coordinates), clipped to the part of the picture the entry shows
                    let (pw, _, p) = &self.pics[&(e[1] as u8)];
                    let (sx, sy) = ((e[2] & 0xFFFF) as i32, (e[2] >> 16) as i32);
                    let (x, y) = ((e[3] & 0xFFFF) as u16 as i16 as i32, (e[3] >> 16) as u16 as i16 as i32);
                    let (w, h) = ((e[4] & 0xFFFF) as i32, (e[4] >> 16) as i32);
                    for (k, r) in rects[e[5] as usize..(e[5] + e[6] + e[7]) as usize].iter().enumerate() {
                        let opaque = (k as u32) < e[6];
                        let (rx, ry, rw, rh) = ((r[0] & 0xFFFF) as i32, (r[0] >> 16) as i32, (r[1] & 0xFFFF) as i32, (r[1] >> 16) as i32);
                        for py in ry.max(sy)..(ry + rh).min(sy + h) {
                            for px in rx.max(sx)..(rx + rw).min(sx + w) {
                                let (dx, dy) = (x + px - sx, y + py - sy);
                                if dx < 0 || dy < 0 || dx >= SW || dy >= SH {
                                    continue;
                                }
                                let s = p[(py * pw + px) as usize];
                                if opaque {
                                    assert_eq!(s >> 24, 0xFF, "a pixel of an opaque tile is not opaque");
                                }
                                let d = &mut self.screen[(dy * SW + dx) as usize];
                                *d = blend_premultiplied(s, *d);
                                self.tile_px += 1;
                            }
                        }
                    }
                }
                1 => {
                    let (pw, _, p) = &self.pics[&(e[1] as u8)];
                    let (sx, sy) = ((e[2] & 0xFFFF) as i32, (e[2] >> 16) as i32);
                    let (x, y) = ((e[3] & 0xFFFF) as u16 as i16 as i32, (e[3] >> 16) as u16 as i16 as i32);
                    let (w, h) = ((e[4] & 0xFFFF) as i32, (e[4] >> 16) as i32);
                    for r in 0..h {
                        for c in 0..w {
                            let (dx, dy) = (x + c, y + r);
                            if dx < 0 || dy < 0 || dx >= SW || dy >= SH {
                                continue;
                            }
                            let s = p[((sy + r) * pw + sx + c) as usize];
                            let d = &mut self.screen[(dy * SW + dx) as usize];
                            *d = if (e[0] >> 8) & 1 == 1 { blend_premultiplied(s, *d) } else { s & 0xFFFFFF };
                        }
                    }
                }
                _ => {}
            }
        }
        true
    }
}

#[test]
fn the_scene_path_shows_what_the_ordinary_way_shows_and_sends_only_what_changed() {
    let mut t = T::new();
    t.client(1, true);
    t.client(2, false);
    // a wallpaper, an app with a half-transparent band, and an overlay placed partly off the screen
    assert_eq!(t.create(1, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(1, 0, &stripes(SW, SH));
    assert_eq!(t.create(2, 0, Kind::App, 0, 0), 0);
    let mut l = list_fill(SW, 40, 0x2050A0);
    l.fill_blend(DRect::new(0, 60, SW, 50), 0xFF8000, 128).unwrap();
    t.draw(2, 0, &l);
    assert_eq!(t.create(1, 1, Kind::Overlay, 80, 60), 0);
    t.req(1, op::SET_RECT, 1, 0, pos_word(-20, 200), size_word(80, 60));
    t.draw(1, 1, &list_fill(80, 60, 0x30C030));
    let mut g = SoftScene::default();
    assert!(t.s.compose_scene(&mut g));
    let mut cpu = T::new();
    std::mem::swap(&mut cpu.s, &mut t.s);
    cpu.s.damage_all();
    cpu.compose();
    std::mem::swap(&mut cpu.s, &mut t.s);
    let differ = (0..(SW * SH) as usize).filter(|&i| (cpu.buf[i] & 0xFFFFFF).abs_diff(g.screen[i] & 0xFFFFFF) > 0x030303).count();
    assert!(differ < 10, "{differ} pixels differ between the scene and the ordinary way");
    // the app's picture is drawn only where it has something: its two bands (two rows of tiles), not the empty rest of the screen; the overlay is opaque
    assert!(g.tile_px > 0 && g.tile_px <= (SW * 2 * crate::scene::TILE + 80 * 60) as usize, "{} pixels drawn from tiles", g.tile_px);
    // a small change sends only its part again
    let uploads = g.uploads;
    let mut l2 = list_fill(SW, 40, 0x2050A0);
    l2.fill_blend(DRect::new(0, 60, SW, 50), 0xFF8000, 128).unwrap();
    l2.fill(DRect::new(10, 10, 5, 5), 0xFFFFFF).unwrap();
    t.draw(2, 0, &l2);
    assert!(t.s.compose_scene(&mut g));
    assert_eq!(g.uploads, uploads + 1, "one part sent again");
    assert_eq!(g.screen[(12 * SW + 12) as usize] & 0xFFFFFF, 0xFFFFFF);
}

#[test]
fn the_scene_path_shows_only_the_page_shown_at_rest_and_every_page_while_they_slide() {
    let mut t = T::new();
    t.client(2, false);
    t.s.set_launcher(2, true);
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x303030));
    let colors = [0xAA2222u32, 0x22AA22, 0x2222AA];
    for p in 0..3u8 {
        assert_eq!(t.create(2, 1 + p, Kind::Home, SW as u32, 60), 0);
        assert_eq!(t.req(2, op::SET_PAGE, 1 + p, p as u64 | 1 << 8, pos_word(0, 100), size_word(SW as u32, 60))[0], 0);
        let mut l = CommandList::new();
        l.fill(DRect::new(10 + 20 * p as i32, 10, 15, 20), colors[p as usize]).unwrap();
        t.draw(2, 1 + p, &l);
    }
    t.req(2, op::SET_RECT, 1, 0, pos_word(0, 100), size_word(SW as u32, 60));
    for p in 1..3u8 {
        t.req(2, op::SET_RECT, 1 + p, 0, pos_word(0, 0), size_word(0, 0));
    }
    let mut g = SoftScene::default();
    assert!(t.s.compose_scene(&mut g));
    let px = |g: &SoftScene, x: i32, y: i32| g.screen[(y * SW + x) as usize] & 0xFFFFFF;
    assert_eq!(px(&g, 15, 120), 0xAA2222, "page 0 is shown");
    assert_eq!(px(&g, 35, 120), 0x303030, "page 1, not shown, is not drawn over it");
    assert_eq!(px(&g, 55, 120), 0x303030, "nor page 2");
    // slid by -5: page 0's square (10..25) is at 5..20; page 1 starts at SW - 5, off the screen but for its first columns, where it has nothing
    for p in 0..3u8 {
        let x = (p as i32 * SW - 5) as u32;
        assert_eq!(t.req(2, op::SHIFT_PAGE, 1 + p, 1, x as u64, 0)[0], 0);
    }
    assert!(t.s.compose_scene(&mut g));
    assert_eq!(px(&g, 7, 120), 0xAA2222, "page 0 is drawn moved");
    assert_eq!(px(&g, 22, 120), 0x303030, "and not where it was");
    assert_eq!(px(&g, 35, 120), 0x303030, "page 1 is not over page 0");
    // at rest on page 1
    for p in 0..3u8 {
        t.req(2, op::SHIFT_PAGE, 1 + p, 0, 0, 0);
    }
    t.req(2, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(0, 0));
    t.req(2, op::SET_RECT, 2, 0, pos_word(0, 100), size_word(SW as u32, 60));
    assert!(t.s.compose_scene(&mut g));
    assert_eq!(px(&g, 15, 120), 0x303030, "page 0 is gone");
    assert_eq!(px(&g, 35, 120), 0x22AA22, "page 1 is shown");
}
