extern crate std;
use super::*;
use metallium_draw::{CommandList, Rect as DRect};
use std::vec::Vec;

const SW: i32 = 200;
const SH: i32 = 300;

struct T {
    s: WindowService<HeapPages>,
    buf: Vec<u32>,
    soft: SoftScene,
}

fn list_fill(w: i32, h: i32, color: u32) -> CommandList {
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, w, h), color).unwrap();
    l
}

impl T {
    fn new() -> T {
        T { s: WindowService::new(SW, SH, HeapPages::default()), buf: std::vec![0; (SW * SH) as usize], soft: SoftScene::default() }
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
    /// A frame, when one is wanted: the scene drawn by the CPU into `buf` (the whole screen).
    fn compose(&mut self) -> Option<Rect> {
        if !self.s.needs_frame() {
            return None;
        }
        let mut f = SoftFrame { soft: &mut self.soft, buf: &mut self.buf, stride: SW as usize, size: (SW, SH) };
        assert!(self.s.compose_scene(&mut f), "the scene was refused");
        Some(Rect::new(0, 0, SW, SH))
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
fn bad_requests_are_refused_and_change_nothing() {
    let mut t = T::new();
    assert_eq!(t.s.request(9, [word0(op::HELLO, 0, 1), 0, 0])[0], E_PERM, "unknown client");
    assert!(t.s.connect(1, false));
    assert_eq!(t.req(1, op::CREATE, 0, 0, 0, 0)[0], E_PERM, "no hello yet");
    assert_eq!(t.req(1, op::HELLO, 0, 99, 0, 0)[0], E_INVAL);
    assert_eq!(t.req(1, op::HELLO, 0, 1, 0, 0)[0], 0);
    assert_eq!(t.req(1, op::CREATE, MAX_WINDOWS as u8, 0, 0, 0)[0], E_INVAL, "window number");
    assert_eq!(t.req(1, op::CREATE, 0, 77, 0, 0)[0], E_INVAL, "kind");
    assert_eq!(t.req(1, op::CREATE, 0, 0, 0, 5)[0], E_INVAL, "parent that does not exist");
    assert_eq!(t.create(1, 0, Kind::App, 0, 0), 0);
    assert_eq!(t.create(1, 0, Kind::App, 0, 0), E_EXIST);
    assert_eq!(t.req(1, op::DESTROY, 3, 0, 0, 0)[0], E_NOENT);
    assert_eq!(t.req(1, 90, 0, 0, 0, 0)[0], E_NOSYS);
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
    assert_eq!(t.glass(1, 0, 1, (0, 0, 0, 10), g), E_INVAL);
    assert_eq!(t.glass(1, 0, 1, (0, 0, 5000, 10), g), E_INVAL);
    // (an app window's pane 0 is the system's glass: the app may not change it)
    assert_eq!(t.glass(1, 0, 0, (0, 0, 10, 10), g), E_PERM);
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
    let mut soft = SoftScene::default();
    assert!(t.s.compose_scene(&mut SoftFrame { soft: &mut soft, buf: &mut big, stride: 300, size: (300, 200) }));
    assert_eq!(big[300 * 199 + 299] & 0xFFFFFF, 0x123456);
    // a buffer that is too small: the scene is refused, nothing is drawn and nothing panics
    t.draw(1, 0, &list_fill(300, 200, 0x654321));
    assert!(!t.s.compose_scene(&mut SoftFrame { soft: &mut soft, buf: &mut big[..100], stride: 300, size: (300, 200) }));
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
    // a part of the window that scrolls (a layer of its own) draws the window's pictures too: the ones sent before it was drawn, and a new one after
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(SW as u32, SH as u32), 1)[0], 0);
    let mut part = CommandList::new();
    part.blit_scaled(metallium_draw::ImageId(7), DRect::new(0, 0, SW, SH), 0, 255).unwrap();
    t.draw(1, 1, &part);
    assert_eq!(t.req(1, op::SET_LAYER, 1, 1, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0x00FF00, "the part shows the window's picture");
    assert_eq!(upload(&mut t, 7, 250, 100, &std::vec![0x0000FFu32; 250 * 100]), 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0x0000FF, "and its new one");
    assert_eq!(t.req(1, op::DESTROY, 1, 0, 0, 0)[0], 0);
    // too big, or not what it said: refused, and what was there stays
    assert_eq!(upload(&mut t, 8, 4000, 4000, &[]), E_NOSPC);
    assert_ne!(upload(&mut t, 9, 10, 10, &std::vec![0u32; 99]), 0);
    assert_eq!(t.req(1, op::IMAGE_DROP, 0, 7, 0, 0)[0], 0);
    t.compose();
    assert_ne!(t.px(10, 10), 0x00FF00);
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
    t.s.wake();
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
    // when it loses the role the window goes, but the session stays locked: the app is not reachable
    t.s.set_lockscreen(3, false);
    t.s.pointer(1, Phase::Down, 60, 60);
    t.s.pointer(1, Phase::Up, 60, 60);
    assert!(!t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })), "still locked");
    // until a passphrase is accepted
    t.s.unlock();
    t.s.pointer(1, Phase::Down, 60, 60);
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })), "the app is reachable again");
}

#[test]
fn a_lock_screen_that_stops_while_locked_does_not_unlock_the_session() {
    let mut t = T::new();
    t.client(1, false); // an app
    t.client(2, true); // the shell
    t.client(3, false); // the lock screen
    t.s.set_lockscreen(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xFF0000));
    assert_eq!(t.create(3, 0, Kind::Lock, 0, 0), 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0xFF0000);
    assert!(!t.s.is_locked());
    // it locks
    assert_eq!(t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    assert!(t.s.is_locked());
    // it may not put its window away by itself
    assert_eq!(t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(0, 0))[0], E_PERM);
    // it stops (a crash, an update): nothing of the app shows, and nothing reaches it
    t.s.disconnect(3);
    t.compose();
    assert_ne!(t.px(10, 10), 0xFF0000, "the app is not on the screen");
    t.events(1);
    t.events(2);
    t.s.pointer(1, Phase::Down, 50, 50);
    t.s.pointer(1, Phase::Up, 50, 50);
    t.s.key(30, true, 0);
    t.s.close_focused();
    let input = |e: &Event| matches!(e, Event::Pointer { .. } | Event::Key { .. } | Event::Close { .. });
    assert!(!t.events(1).iter().any(input) && !t.events(2).iter().any(input), "no touch, key or back reaches anything");
    // it comes back: its new lock window is told the session is locked (Configure bit 3)
    t.client(4, false);
    t.s.set_lockscreen(4, true);
    assert_eq!(t.create(4, 0, Kind::Lock, 0, 0), 0);
    t.compose();
    let told = t.events(4).into_iter().any(|e| matches!(e, Event::Configure { window: 0, state, .. } if state & 8 != 0));
    assert!(told, "the new lock screen is told to lock");
    assert_eq!(t.req(4, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, SW, SH), 0x112233).unwrap();
    t.draw(4, 0, &l);
    t.compose();
    assert_eq!(t.px(10, 10), 0x112233);
    // the passphrase accepted: the lock goes and the app is back
    t.s.unlock();
    assert_eq!(t.req(4, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(0, 0))[0], 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0xFF0000);
    t.events(4);
    t.compose();
    assert!(!t.events(4).into_iter().any(|e| matches!(e, Event::Configure { state, .. } if state & 8 != 0)), "not told to lock any more");
}

/// A machine that keeps a picture in each slot.
#[test]
fn a_page_without_glass_is_kept_with_its_transparency_from_over_black_and_over_white() {
    // nothing drawn: all of it shows through
    assert_eq!(super::premultiplied(0x000000, 0xFFFFFF), 0x0000_0000);
    // opaque red: the same over both
    assert_eq!(super::premultiplied(0xFF0000, 0xFF0000), 0xFFFF_0000);
    // red at half: half of the white shows through, the colour is premultiplied
    assert_eq!(super::premultiplied(0x800000, 0xFF7F7F), 0x8080_0000);
}

/// A software stand-in for the GPU's scene path: pictures kept as pixel arrays, the scene drawn the way the display driver draws it (pictures replaced or blended premultiplied;
/// glass shaded with the same library as the ordinary way).

#[test]
fn a_window_with_a_picture_of_its_own_shows_any_part_of_it_and_a_window_partly_off_the_screen_keeps_its_coordinates() {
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
    t.compose();
    let uploads = t.soft.uploads;
    for h in [60, 100, 150, 120, 70, 30, 0, 90] {
        t.req(2, op::SET_RECT, 0, 0, pos_word(lx, ly + lh - h), size_word(lw as u32, h as u32));
        t.compose();
        assert_eq!(t.soft.uploads, uploads, "moving the window's edge does not draw its picture again (h = {h})");
        let mut fresh = build(h);
        fresh.compose();
        assert!(t.buf == fresh.buf, "h = {h}: what the screen shows is what a fresh frame shows");
        if h >= 30 {
            assert_eq!(t.px(lx + 55, ly + 125), 0x00AAFF, "h = {h}: the lower square shows");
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

#[test]
fn a_scene_blends_transparent_windows_draws_only_their_tiles_and_sends_only_what_changed() {
    let mut t = T::new();
    t.client(1, true);
    t.client(2, false);
    // a wallpaper, an app with a half-transparent band, and an overlay placed partly off the screen
    assert_eq!(t.create(1, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x0000FF));
    assert_eq!(t.create(2, 0, Kind::App, 0, 0), 0);
    let mut l = list_fill(SW, 40, 0x2050A0);
    l.fill_blend(DRect::new(0, 70, SW, 50), 0xFF0000, 128).unwrap();
    t.draw(2, 0, &l);
    assert_eq!(t.create(1, 1, Kind::Overlay, 80, 60), 0);
    t.req(1, op::SET_RECT, 1, 0, pos_word(-20, 200), size_word(80, 60));
    t.draw(1, 1, &list_fill(80, 60, 0x30C030));
    t.compose();
    assert_eq!(t.px(5, 5), 0x2050A0, "the app's opaque band");
    // where the app has nothing, what is under it shows as it is: no glass is put under an app window (a blur every frame that the app's black page would hide)
    assert_eq!(t.px(5, 150), 0x0000FF, "the wallpaper, neither blurred nor tinted");
    let mid = t.px(5, 90);
    assert!((0x7E..=0x82).contains(&(mid >> 16)) && (mid >> 8) & 0xFF == 0 && (0x7D..=0x81).contains(&(mid & 0xFF)), "half red over the wallpaper: {mid:06x}");
    assert_eq!(t.px(10, 220), 0x30C030, "the overlay, from its 21st column");
    // the app's picture is drawn only where it has something: its two bands (two rows of tiles each at most), not the empty rest of the screen; the overlay is opaque
    assert!(t.soft.tile_px > 0 && t.soft.tile_px <= (SW * 3 * TILE + 80 * 60) as usize, "{} pixels drawn from tiles", t.soft.tile_px);
    // a small change sends only its part again
    let uploads = t.soft.uploads;
    let mut l2 = list_fill(SW, 40, 0x2050A0);
    l2.fill_blend(DRect::new(0, 70, SW, 50), 0xFF0000, 128).unwrap();
    l2.fill(DRect::new(10, 10, 5, 5), 0xFFFFFF).unwrap();
    t.draw(2, 0, &l2);
    t.compose();
    assert_eq!(t.soft.uploads, uploads + 1, "one part sent again");
    assert_eq!(t.px(12, 12), 0xFFFFFF);
    // nothing changed: no frame
    assert_eq!(t.compose(), None);
}

#[test]
fn a_scene_shows_only_the_page_shown_at_rest_and_every_page_while_they_slide() {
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
    t.compose();
    assert_eq!(t.px(15, 120), 0xAA2222, "page 0 is shown");
    assert_eq!(t.px(35, 120), 0x303030, "page 1, not shown, is not drawn over it");
    assert_eq!(t.px(55, 120), 0x303030, "nor page 2");
    // slid by -5: page 0's square (10..25) is at 5..20; page 1 starts at SW - 5, off the screen but for its first columns, where it has nothing
    for p in 0..3u8 {
        let x = (p as i32 * SW - 5) as u32;
        assert_eq!(t.req(2, op::SHIFT_PAGE, 1 + p, 1, x as u64, 0)[0], 0);
    }
    t.compose();
    assert_eq!(t.px(7, 120), 0xAA2222, "page 0 is drawn moved");
    assert_eq!(t.px(22, 120), 0x303030, "and not where it was");
    assert_eq!(t.px(35, 120), 0x303030, "page 1 is not over page 0");
    // at rest on page 1
    for p in 0..3u8 {
        t.req(2, op::SHIFT_PAGE, 1 + p, 0, 0, 0);
    }
    t.req(2, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(0, 0));
    t.req(2, op::SET_RECT, 2, 0, pos_word(0, 100), size_word(SW as u32, 60));
    t.compose();
    assert_eq!(t.px(15, 120), 0x303030, "page 0 is gone");
    assert_eq!(t.px(35, 120), 0x22AA22, "page 1 is shown");
}

#[test]
fn pictures_lost_with_the_gpu_are_made_and_sent_again_to_the_cpu() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x123456));
    t.compose();
    // the CPU draws from now on and has none of the pictures: everything is made and sent again
    t.soft = SoftScene::default();
    t.s.scene_lost();
    t.buf.fill(0);
    assert!(t.compose().is_some());
    assert_eq!(t.px(50, 50), 0x123456);
    assert!(t.soft.uploads >= 1);
}


#[test]
fn a_scaled_window_is_its_picture_fitted_into_the_rectangle_and_gets_no_touches() {
    let mut t = T::new();
    t.client(2, true);
    t.create(2, 0, Kind::Overlay, 100, 80);
    t.req(2, op::SET_RECT, 0, 0, pos_word(20, 30), size_word(100, 80));
    let mut l = CommandList::new();
    // (the left half red, the right half blue)
    l.fill(DRect::new(0, 0, 50, 80), 0xFF0000).unwrap();
    l.fill(DRect::new(50, 0, 50, 80), 0x0000FF).unwrap();
    t.draw(2, 0, &l);
    t.compose();
    let uploads = t.soft.uploads;
    // half the size, its top left at (100, 50)
    assert_eq!(t.req(2, op::SET_SCALE, 0, 1, pos_word(100, 50), size_word(50, 40))[0], 0);
    t.compose();
    assert_eq!(t.soft.uploads, uploads, "scaling draws nothing again");
    assert_eq!(t.px(110, 60), 0xFF0000);
    assert_eq!(t.px(140, 80), 0x0000FF);
    assert_eq!(t.px(155, 60), 0, "nothing right of the rectangle");
    assert_eq!(t.px(40, 50), 0, "nothing at the window's own place");
    // a touch where it is not scaled, or where it is shown, reaches nothing
    t.events(2);
    t.s.pointer(1, Phase::Down, 40, 50);
    t.s.pointer(1, Phase::Up, 40, 50);
    t.s.pointer(2, Phase::Down, 110, 60);
    t.s.pointer(2, Phase::Up, 110, 60);
    assert!(!t.events(2).iter().any(|e| matches!(e, Event::Pointer { .. })), "a scaled window gets no touches");
    // partly off the screen: what is on it shows; unscaled again: at its own place
    assert_eq!(t.req(2, op::SET_SCALE, 0, 1, pos_word(-25, 0), size_word(50, 40))[0], 0);
    t.compose();
    assert_eq!(t.px(10, 10), 0x0000FF);
    assert_eq!(t.req(2, op::SET_SCALE, 0, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!(t.px(40, 50), 0xFF0000);
    assert_eq!(t.px(110, 60), 0x0000FF);
    assert_eq!(t.req(2, op::SET_SCALE, 0, 1, pos_word(0, 0), size_word(0, 10))[0], E_INVAL, "an empty rectangle is refused");
}

#[test]
fn a_window_far_off_the_screen_makes_no_picture_and_the_service_goes_on() {
    let mut t = T::new();
    t.client(2, true);
    t.create(2, 0, Kind::Overlay, 100, 80);
    // (wholly off the screen to its top left: its clipped rectangle is empty, its origin far away; this once asked for a picture of 20000 x 20000)
    t.req(2, op::SET_RECT, 0, 0, pos_word(-20000, -20000), size_word(100, 80));
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, 100, 80), 0xFF0000).unwrap();
    t.draw(2, 0, &l);
    assert!(t.compose().is_some());
    assert_eq!(t.px(10, 10), 0);
    // brought onto the screen, it shows
    t.req(2, op::SET_RECT, 0, 0, pos_word(10, 10), size_word(100, 80));
    assert!(t.compose().is_some());
    assert_eq!(t.px(20, 20), 0xFF0000);
}

#[test]
fn a_pane_with_a_shadow_darkens_only_round_it_and_the_shadow_scales_with_its_window() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xFFFFFF));
    t.create(2, 0, Kind::Overlay, 120, 100);
    t.req(2, op::SET_RECT, 0, 0, pos_word(40, 100), size_word(120, 100));
    t.draw(2, 0, &CommandList::new());
    let g = GlassSpec { radius: 12, blur: 4, tint_alpha: 0, specular: 0, refract: 0, dispersion: 0, edge: 0, ..GlassSpec::default() };
    assert_eq!(t.glass(2, 0, 0, (0, 0, 120, 100), g), 0);
    // (moved right and down by as much as it spreads: none left of the pane or over it)
    let sh = ShadowSpec { spread: 16, alpha: 200, dx: 16, dy: 16 };
    assert_eq!(t.req(2, op::SET_SHADOW, 0, 1 << 8, sh.pack(), 0)[0], 0);
    assert_eq!(t.req(2, op::SET_SHADOW, 0, MAX_GLASS as u64 | 1 << 8, sh.pack(), 0)[0], E_INVAL);
    t.compose();
    let dark = |p: u32| 255 - (p & 0xFF);
    // right of the pane and under it, dark, less so further out; left of it and over it nothing; far away and inside, nothing
    assert!(dark(t.px(163, 150)) > 60, "{:x}", t.px(163, 150));
    assert!(dark(t.px(100, 203)) > 60, "{:x}", t.px(100, 203));
    assert!(dark(t.px(180, 150)) < dark(t.px(163, 150)));
    for (x, y) in [(37, 150), (30, 150), (100, 97), (100, 90), (37, 97), (5, 5), (100, 260)] {
        assert_eq!(t.px(x, y), 0xFFFFFF, "({x},{y})");
    }
    assert_eq!(t.px(100, 150), 0xFFFFFF, "nothing under the pane itself");
    // scaled to half: the shadow goes with it, and is smaller
    assert_eq!(t.req(2, op::SET_SCALE, 0, 1, pos_word(100, 20), size_word(60, 50))[0], 0);
    t.compose();
    assert!(dark(t.px(162, 45)) > 40, "{:x}", t.px(162, 45));
    assert_eq!(t.px(98, 45), 0xFFFFFF, "none left of it");
    assert_eq!(t.px(163, 150), 0xFFFFFF, "nothing at the window's own place");
    // taken away
    assert_eq!(t.req(2, op::SET_SHADOW, 0, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!(t.px(162, 45), 0xFFFFFF);
}

#[test]
fn the_settings_app_may_set_the_brightness_and_the_look_and_other_apps_may_not() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.client(3, true);
    t.s.set_settings(2, true);
    t.create(2, 0, Kind::App, 0, 0);
    t.create(3, 0, Kind::Overlay, 1080, 40);
    t.events(3);
    assert!(t.s.may_set(2) && !t.s.may_set(1) && !t.s.is_shell(2), "Settings uses the settings requests and is no shell client");
    assert_eq!(t.req(1, op::BRIGHTNESS, 0, 1 << 8 | 40, 0, 0)[0], E_PERM, "an app may not");
    assert_eq!(t.req(2, op::BRIGHTNESS, 0, 1 << 8 | 40, 0, 0), [0, 40, 0]);
    assert_eq!(t.s.take_brightness(), Some(40));
    assert!(t.events(3).iter().any(|e| matches!(e, Event::Configure { .. })), "the shell is told, so that its slider follows and it keeps the brightness");
    assert_eq!(t.req(2, op::BRIGHTNESS, 0, 3 << 8 | 45, 0, 0), [0, 45, 0], "a step of a finger on the slider");
    assert_eq!(t.s.take_brightness(), Some(45), "the screen follows at once");
    assert!(!t.events(3).iter().any(|e| matches!(e, Event::Configure { .. })), "but the shell is not told of every step");
    let w = Theme { control: 0x2266FF, ..Theme::default() }.pack();
    assert_eq!(t.req(1, op::SET_THEME, 0, 0, w[0], w[1])[0], E_PERM);
    assert_eq!(t.req(2, op::SET_THEME, 0, 0, w[0], w[1])[0], 0);
    assert_eq!(t.req(2, op::SET_THEME, 0, 1, w[2], w[3])[0], 0);
    assert_eq!(t.req(1, op::THEME, 0, 0, 0, 0)[1..], w[..2], "every app reads the new look");
    t.s.set_settings(2, false);
    assert_eq!(t.req(2, op::BRIGHTNESS, 0, 1 << 8 | 50, 0, 0)[0], E_PERM, "taken away, it may not any more");
    assert!(t.s.wins.iter().any(|x| x.client == 2 && x.kind == Kind::App), "it keeps its app window: Settings is an app");
}

#[test]
fn a_shell_client_sets_the_brightness_and_the_machine_is_told_the_latest_once() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, true);
    assert_eq!(t.req(1, op::BRIGHTNESS, 0, 1 << 8 | 40, 0, 0)[0], E_PERM, "an app may not");
    assert_eq!(t.req(2, op::BRIGHTNESS, 0, 0, 0, 0), [0, 100, 0], "100 until set");
    assert_eq!(t.s.take_brightness(), None);
    t.req(2, op::BRIGHTNESS, 0, 1 << 8 | 30, 0, 0);
    assert_eq!(t.req(2, op::BRIGHTNESS, 0, 1 << 8 | 250, 0, 0)[1], 100, "more than 100 is 100");
    t.req(2, op::BRIGHTNESS, 0, 1 << 8 | 55, 0, 0);
    assert_eq!(t.s.take_brightness(), Some(55));
    assert_eq!(t.s.take_brightness(), None);
    assert_eq!(t.req(2, op::BRIGHTNESS, 0, 0, 0, 0)[1], 55);
}

#[test]
fn an_app_flicked_home_through_recents_leaves_nothing_behind() {
    // (what the phone did: the home screen, an app opened from it, then a flick up: SystemUI shows the app and the home screen as cards that follow the finger,
    // takes the app out of the front, then takes the cards away)
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(3, 0, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00AA00));
    t.s.set_front(None);
    let mut now = 1000u64;
    t.s.animate(now);
    let mut run = |t: &mut T, ms: u64| {
        let end = now + ms;
        while now < end {
            now += 1;
            t.s.animate(now);
        }
    };
    run(&mut t, 300);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    t.s.set_front(Some(1));
    run(&mut t, 300);
    t.compose();
    assert_eq!(t.px(5, 5), 0xAA0000, "the app is open");
    let card = |task: u64, r: (i32, i32, u32, u32)| (1 | 20 << 8 | task << 16, pos_word(r.0, r.1), size_word(r.2, r.3));
    for k in 0..10 {
        let (a, w1, w2) = card(1, (k, k, (SW - 2 * k) as u32, (SH - 2 * k) as u32));
        t.req(3, op::SHOW_APP, 0, a, w1, w2);
        let (a, w1, w2) = card(op::HOME_CARD as u64, (-SW + k, k, (SW - 2 * k) as u32, (SH - 2 * k) as u32));
        t.req(3, op::SHOW_APP, 0, a, w1, w2);
        run(&mut t, 16);
        t.compose();
    }
    t.s.set_front(None);
    run(&mut t, 5);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 0, 0, 0)[0], 0);
    run(&mut t, 400);
    t.compose();
    assert_eq!(t.px(5, 5), 0x00AA00, "the home screen, whole");
    assert_eq!(t.px(SW / 2, SH / 2), 0x00AA00, "no trace of the app");
    assert!(!t.s.animate(now + 1), "nothing is still fading");
}

#[test]
fn windows_made_while_the_fades_run_show_and_only_apps_and_the_home_screen_fade() {
    // (what the phone showed: the wallpaper made after the first `animate` started faded out, and nothing ever faded it back in: the screen was black)
    let mut t = T::new();
    t.client(3, true);
    t.s.animate(1000);
    t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x3344AA));
    t.s.animate(1020);
    t.compose();
    assert_eq!(t.px(5, 5), 0x3344AA, "the wallpaper shows at once");
    t.create(3, 1, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32 / 2));
    t.draw(3, 1, &list_fill(SW, SH / 2, 0x00AA00));
    t.s.set_front(None);
    let mut now = 1020;
    t.s.animate(now);
    t.compose();
    assert_ne!(t.px(5, 5), 0x00AA00, "the home screen fades in");
    while t.s.animate(now) {
        now += 16;
        assert!(now < 2000, "it must end");
    }
    t.compose();
    assert_eq!((t.px(5, 5), t.px(5, SH - 5)), (0x00AA00, 0x3344AA), "the home screen over the wallpaper");
}

#[test]
fn a_client_fades_its_own_window() {
    let mut t = T::new();
    t.client(1, true);
    t.create(1, 0, Kind::Wallpaper, SW as u32, SH as u32);
    t.req(1, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(1, 0, &list_fill(SW, SH, 0x000000));
    t.create(1, 1, Kind::Overlay, SW as u32, 100);
    t.req(1, op::SET_RECT, 1, 0, pos_word(0, SH as i32 - 100), size_word(SW as u32, 100));
    t.draw(1, 1, &list_fill(SW, 100, 0xFFFFFF));
    t.compose();
    assert_eq!(t.px(5, SH - 5), 0xFFFFFF);
    assert_eq!(t.req(1, op::SET_FADE, 1, 128, 0, 0)[0], 0);
    t.compose();
    let p = t.px(5, SH - 5);
    assert!((0x60..0xA0).contains(&(p & 0xFF)), "half faded: {p:06x}");
    t.req(1, op::SET_FADE, 1, 255, 0, 0);
    t.compose();
    assert_eq!(t.px(5, SH - 5), 0x000000, "gone");
    t.req(1, op::SET_FADE, 1, 0, 0, 0);
    t.compose();
    assert_eq!(t.px(5, SH - 5), 0xFFFFFF, "back");
}

#[test]
fn a_fade_ends_however_often_it_is_asked_to_move() {
    // (the screen task asks many times a millisecond while it is busy: each ask that comes too soon must not swallow the time gone)
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    t.s.set_front(None);
    t.s.animate(1000);
    t.s.set_front(Some(1));
    let mut us = 1_000_000u64;
    let mut done = false;
    while us < 1_400_000 {
        us += 200; // five asks a millisecond
        if !t.s.animate(us / 1000) {
            done = true;
            break;
        }
    }
    assert!(done, "the fade must end within 400 ms");
    t.compose();
    assert_eq!(t.px(5, 5), 0xAA0000);
}

#[test]
fn an_app_fades_in_as_it_opens_and_out_as_it_closes_over_the_home_screen() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(3, 0, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00AA00));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    t.s.set_front(None);
    t.s.animate(1000); // (the first time: what is there is there)
    t.compose();
    assert_eq!(t.px(5, 5), 0x00AA00, "the home screen");
    // the app opens: over 220 ms the red takes the place of the green, through the colours between, and nothing is touchable that is going
    t.s.set_front(Some(1));
    assert!(t.s.animate(1010), "fading");
    t.compose();
    let early = t.px(5, 5);
    assert!(early >> 16 < 0x40 && early >> 8 & 0xFF > 0x80, "a little of the app over the home screen: {early:#x}");
    let mut now = 1010;
    while now < 1120 {
        now += 20;
        t.s.animate(now);
    }
    t.compose();
    let mid = t.px(5, 5);
    assert!(mid >> 16 > 0x20 && mid >> 16 < 0x90, "half way: {mid:#x}");
    while t.s.animate(now) {
        now += 20;
        assert!(now < 1600, "it must end");
    }
    t.compose();
    assert_eq!(t.px(5, 5), 0xAA0000, "the app");
    // and closes: the home screen comes back through it
    t.s.set_front(None);
    now += 20;
    t.s.animate(now);
    t.compose();
    let start = t.px(5, 5);
    assert!(start >> 16 > 0x90, "still mostly the app: {start:#x}");
    let end = now + 400;
    while now < end {
        now += 20;
        t.s.animate(now);
    }
    t.compose();
    assert_eq!(t.px(5, 5), 0x00AA00, "the home screen again");
}

#[test]
fn the_manager_says_which_app_is_in_front_and_the_home_screen_shows_when_none_is() {
    let mut t = T::new();
    t.client(1, false); // an app
    t.client(2, false); // another app
    t.client(3, true); // the shell (also the home screen here)
    t.create(3, 0, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00AA00));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x222222));
    t.compose();
    assert_eq!(t.px(5, 5), 0x222222, "before the manager says anything, the app raised last is shown");
    // the manager puts app 1 in front: only its window shows, it has the keys, and app 2 is told it is hidden
    t.events(1);
    t.events(2);
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!(t.px(5, 5), 0x111111);
    assert!(t.events(2).iter().any(|e| matches!(e, Event::Configure { window: 0, state: 0, .. })), "the app that is not in front is told it is hidden");
    t.s.key(30, true, 0);
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Key { code: 30, .. })), "the app in front has the keys");
    // app 2 cannot bring itself to the front, by asking or by touch
    assert_eq!(t.req(2, op::FOCUS, 0, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!(t.px(5, 5), 0x111111, "FOCUS does not put another program in front");
    // none in front: the home screen
    t.s.set_front(None);
    t.compose();
    assert_eq!(t.px(5, 5), 0x00AA00);
    t.s.pointer(1, Phase::Down, 20, 20);
    t.s.pointer(1, Phase::Up, 20, 20);
    assert!(t.events(3).iter().any(|e| matches!(e, Event::Pointer { .. })), "the home screen has the touches");
    assert!(!t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })));
}

#[test]
fn gesture_areas_are_the_shells_and_exist_only_while_an_app_is_in_front_and_back_closes_that_app() {
    let mut t = T::new();
    t.client(1, false); // an app
    t.client(3, true); // the shell
    assert_eq!(t.create(1, 1, Kind::Gesture, 0, 0), E_PERM, "an app may not have a gesture area");
    assert_eq!(t.create(3, 0, Kind::Gesture, 0, 0), 0);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, SH - 20), size_word(SW as u32, 20));
    t.draw(3, 0, &list_fill(SW, 20, 0xFFFFFF));
    assert_eq!(t.req(1, op::BACK, 0, 0, 0, 0)[0], E_PERM, "only the shell may say back");
    assert_eq!(t.req(3, op::BACK, 0, 0, 0, 0)[0], E_NOENT, "no app in front: nothing to go back from");
    t.s.set_front(None);
    t.events(3);
    t.s.pointer(1, Phase::Down, 50, SH - 5);
    assert!(!t.events(3).iter().any(|e| matches!(e, Event::Pointer { .. })), "no gesture area while the home screen shows");
    t.s.pointer(1, Phase::Up, 50, SH - 5);
    // an app comes to the front: the area is there, above it, and a touch on it leaves the app the keys
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!((t.px(5, SH - 5), t.px(5, 100)), (0xFFFFFF, 0x111111));
    t.events(3);
    t.s.pointer(1, Phase::Down, 50, SH - 5);
    t.s.pointer(1, Phase::Up, 50, SH - 5);
    assert!(t.events(3).iter().any(|e| matches!(e, Event::Pointer { window: 0, .. })), "the gesture area has the swipe");
    t.events(1);
    t.s.key(30, true, 0);
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Key { .. })), "the app keeps the keys");
    // back: the app in front is asked to close its window
    assert_eq!(t.req(3, op::BACK, 0, 0, 0, 0)[0], 0);
    assert!(t.events(1).contains(&Event::Close { window: 0 }));
}

#[test]
fn an_app_is_placed_between_the_shells_bars() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    assert_eq!(t.req(1, op::SET_INSETS, 0, 0, size_word(30, 20), 0)[0], E_PERM);
    assert_eq!(t.req(3, op::SET_INSETS, 0, 0, size_word(30, 20), 0)[0], 0);
    t.create(1, 0, Kind::App, 0, 0);
    let ev = t.events(1);
    // (the app has the whole screen, under the bars, and is told what they take)
    assert!(ev.contains(&Event::Configure { window: 0, w: SW as u32, h: SH as u32, state: with_insets(3, 30, 20) }), "{ev:?}");
    assert_eq!(app_insets(with_insets(3, 30, 20)), (30, 20));
    t.draw(1, 0, &list_fill(SW, SH, 0x123456));
    t.compose();
    assert_eq!((t.px(5, 0), t.px(5, SH - 1)), (0x123456, 0x123456), "the app's window reaches under the bars");
    // the bars change: the app hears it
    assert_eq!(t.req(3, op::SET_INSETS, 0, 0, size_word(40, 20), 0)[0], 0);
    assert!(t.events(1).contains(&Event::Configure { window: 0, w: SW as u32, h: SH as u32, state: with_insets(3, 40, 20) }));
    // a touch is in the window's own coordinates
    t.s.pointer(1, Phase::Down, 10, 40);
    assert!(t.events(1).contains(&Event::Pointer { window: 0, id: 1, phase: Phase::Down, x: 10, y: 40 }));
}

/// The shell makes the dropdown early and keeps it hidden; recents' overlay, made later, must not lie over it when it is shown.
#[test]
fn a_hidden_shell_overlay_shown_again_comes_on_top() {
    let mut t = T::new();
    t.client(3, true);
    let full = |t: &mut T, win: u8, colour: u32| {
        t.create(3, win, Kind::Overlay, SW as u32, SH as u32);
        t.req(3, op::SET_RECT, win, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
        t.draw(3, win, &list_fill(SW, SH, colour));
    };
    full(&mut t, 0, 0x111111);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(0, 0));
    full(&mut t, 1, 0x222222);
    t.compose();
    assert_eq!(t.px(50, 50), 0x222222);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.compose();
    assert_eq!(t.px(50, 50), 0x111111);
}

#[test]
fn recents_shows_the_apps_as_cards_and_gives_them_back() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.client(3, true); // the shell, with the home screen and a recents overlay
    t.create(3, 0, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00AA00));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x222222));
    t.s.set_front(Some(2));
    t.compose();
    let card = |on: bool, task: u64, r: (i32, i32, u32, u32)| (on as u64 | 20 << 8 | task << 16, pos_word(r.0, r.1), size_word(r.2, r.3));
    // only the shell may
    let (a, w1, w2) = card(true, 1, (10, 50, 80, 120));
    assert_eq!(t.req(1, op::SHOW_APP, 0, a, w1, w2)[0], E_PERM);
    t.events(1);
    // two cards side by side: each app's window fitted into its card, the home screen gone, the wallpaper (black here) round them
    assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
    let (a2, w1, w2) = card(true, 2, (110, 50, 80, 120));
    assert_eq!(t.req(3, op::SHOW_APP, 0, a2, w1, w2)[0], 0);
    t.compose();
    assert_eq!((t.px(50, 110), t.px(150, 110), t.px(100, 20), t.px(5, 5)), (0x111111, 0x222222, 0, 0), "cards in their places, nothing else of the apps or the home screen");
    // the app not in front is told it shows (it may draw), and no app gets touches: the shell decides what a touch on a card does
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Configure { window: 0, state, .. } if state & 1 != 0)));
    t.s.pointer(1, Phase::Down, 50, 110);
    t.s.pointer(1, Phase::Up, 50, 110);
    assert!(!t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })) && !t.events(2).iter().any(|e| matches!(e, Event::Pointer { .. })));
    // one card goes (the app was closed), then all: the app in front shows again, whole
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 << 16, 0, 0)[0], 0);
    t.compose();
    assert_eq!((t.px(50, 110), t.px(150, 110)), (0, 0x222222));
    assert_eq!(t.req(3, op::SHOW_APP, 0, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!((t.px(5, 5), t.px(150, 110)), (0x222222, 0x222222));
    // none in front, no cards: the home screen
    t.s.set_front(None);
    t.compose();
    assert_eq!(t.px(5, 5), 0x00AA00);
}

#[test]
fn a_recents_card_fades_its_apps_text_symbols_and_images_only() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    // (a red image, 20 by 20)
    assert_eq!(t.req(1, op::IMAGE_BEGIN, 0, 5, 20, 20)[0], 0);
    let bytes: Vec<u8> = std::vec![0xFF0000u32; 400].iter().flat_map(|p| p.to_le_bytes()).collect();
    ring::scratch_write(t.s.pages().get(1).unwrap(), &bytes);
    assert_eq!(t.req(1, op::IMAGE_CHUNK, 0, bytes.len() as u64, 0, 0)[0], 0);
    assert_eq!(t.req(1, op::IMAGE_COMMIT, 0, 0, 0, 0)[0], 0);
    let mut l = list_fill(SW, SH, 0x000040);
    l.fill(DRect::new(100, 100, 40, 40), 0x00FF00).unwrap();
    l.label(10, 10, metallium_draw::FaceId::Large, 0xFFFFFF, 255, "HHHH").unwrap();
    // (a glyph shape: a white square as a polygon, in sixteenths)
    l.poly(&[(150 * 16, 20 * 16), (180 * 16, 20 * 16), (180 * 16, 50 * 16), (150 * 16, 50 * 16)], 0xFFFFFF, 255).unwrap();
    // (the image copied as it is, and scaled)
    l.blit(metallium_draw::ImageId(5), 20, 200).unwrap();
    l.blit_scaled(metallium_draw::ImageId(5), DRect::new(100, 200, 40, 40), 0, 255).unwrap();
    t.draw(1, 0, &l);
    t.s.set_front(Some(1));
    t.compose();
    // (the brightest red in the text's place: white text has full red, the background none)
    let text = |t: &T| (10..60).flat_map(|x| (10..50).map(move |y| (x, y))).map(|(x, y)| t.px(x, y) >> 16).max().unwrap();
    assert_eq!(text(&t), 0xFF, "the text shows in the app");
    // a card the size of the screen (no scaling), the text faded half, then all the way, then back
    let card = |fade: u64| (1 | 1 << 16, pos_word(0, 0), size_word(SW as u32, SH as u32) | fade << 32);
    for (step, (fade, lo, hi)) in [(0u64, 0xFF, 0xFF), (128, 0x60, 0xA0), (255, 0, 0), (0, 0xFF, 0xFF)].into_iter().enumerate() {
        let (a, w1, w2) = card(fade);
        assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
        let _ = step;
        t.compose();
        // (a fade, when one is asked for, draws the app's content again in its own picture: no second picture is kept for it)
        let v = text(&t);
        assert!((lo..=hi).contains(&v), "fade {fade}: text red {v:#x}");
        assert_eq!(t.px(110, 110), 0x00FF00, "fade {fade}: what is not text stays as it was");
        let g = t.px(165, 35) >> 16;
        assert!((lo..=hi).contains(&g), "fade {fade}: glyph red {g:#x}");
        for (x, y) in [(30, 210), (120, 220)] {
            let i = t.px(x, y) >> 16;
            assert!((lo..=hi).contains(&i), "fade {fade}: image red at ({x}, {y}) {i:#x}");
        }
    }
    // the card goes: the text is whole again
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 << 16, 0, 0)[0], 0);
    t.compose();
    assert_eq!(text(&t), 0xFF);
}

#[test]
fn the_system_look_is_the_window_services_and_the_shell_changes_it_for_every_app() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    let read = |t: &mut T, c: u32| {
        let (a, b) = (t.req(c, op::THEME, 0, 0, 0, 0), t.req(c, op::THEME, 0, 1, 0, 0));
        assert_eq!((a[0], b[0]), (0, 0));
        Theme::unpack([a[1], a[2], b[1], b[2]])
    };
    assert_eq!(read(&mut t, 1), Theme::default(), "any app reads the look; it is the design until the shell says otherwise");
    assert_eq!(t.s.wins.iter().find(|w| w.kind == Kind::App).map(|w| w.glass[0].is_none()), Some(true), "no glass under an app's window: its page is black");
    let new = Theme { control: 0xFF8800, tint: 0x200810, ..Theme::default() };
    let w = new.pack();
    assert_eq!(t.req(1, op::SET_THEME, 0, 0, w[0], w[1])[0], E_PERM, "an app may not change the look");
    t.events(1);
    assert_eq!(t.req(3, op::SET_THEME, 0, 0, w[0], w[1])[0], 0);
    assert_eq!(read(&mut t, 1), Theme::default(), "half a look is not used");
    assert_eq!(t.req(3, op::SET_THEME, 0, 1, w[2], w[3])[0], 0);
    assert_eq!(read(&mut t, 1), new);
    assert!(t.events(1).iter().any(|e| matches!(e, Event::Configure { window: 0, .. })), "the app is told, so that it draws again with the new look");
    assert_eq!(t.s.wins.iter().find(|w| w.kind == Kind::App).map(|w| w.glass[0].is_none()), Some(true), "and a new tint puts none there");
    assert_eq!(t.req(3, op::SET_THEME, 0, 1, w[2], w[3])[0], E_INVAL, "a second half without a first");
}

#[test]
fn an_app_has_menus_over_its_own_window_only_and_they_go_with_it() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x00FF00));
    // (no popup of its own: none without a parent, none over a window that is not an app window)
    assert_eq!(t.create(1, 1, Kind::Popup, 40, 20), E_PERM);
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(40, 20), 1)[0], 0, "a menu over its own app window");
    assert_eq!(t.req(1, op::CREATE, 2, Kind::Popup as u64, size_word(40, 20), 2)[0], E_PERM, "not over its menu");
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(10, 100), size_word(40, 20))[0], 0);
    t.draw(1, 1, &list_fill(40, 20, 0xFF0000));
    t.compose();
    assert_eq!(t.px(20, 110), 0xFF0000, "the menu shows over its app");
    // another app in front: the menu goes with its app
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x0000FF));
    t.compose();
    assert_eq!(t.px(20, 110), 0x0000FF, "not over another app");
    t.req(1, op::FOCUS, 0, 0, 0, 0);
    t.compose();
    assert_eq!(t.px(20, 110), 0xFF0000, "back with its app");
}

#[test]
fn an_app_asks_for_the_keyboard_the_shell_types_into_it_and_the_app_makes_room() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.compose();
    assert_eq!(t.create(1, 1, Kind::Keyboard, SW as u32, 60), E_PERM, "the keyboard is the shell's");
    assert_eq!(t.create(3, 5, Kind::Keyboard, SW as u32, 60), 0);
    t.compose();
    t.events(1);
    t.events(3);
    let input = |t: &mut T| t.events(3).into_iter().filter_map(|e| if let Event::Input { on, .. } = e { Some(on) } else { None }).last();
    let bottom = |t: &mut T| t.events(1).into_iter().filter_map(|e| if let Event::Configure { window: 0, state, .. } = e { Some(app_insets(state).1) } else { None }).last();
    // nobody types yet: no keys from the keyboard
    assert_eq!(t.req(3, op::TYPE, 0, 0, 30, 1)[0], E_INVAL);
    // the app's text field is being typed in: the shell is told, and its keys reach the app
    assert_eq!(t.req(1, op::INPUT, 0, 1, 0, 0)[0], 0);
    assert_eq!(input(&mut t), Some(true));
    assert_eq!(t.req(1, op::TYPE, 0, 0, 30, 1)[0], E_PERM, "only the shell types");
    assert_eq!(t.req(3, op::TYPE, 0, 0, 30, 1 | 1 << 8)[0], 0);
    assert!(t.events(1).contains(&Event::Key { window: 0, code: 30, down: true, mods: 1 }));
    // the keyboard comes up: the app's bottom inset grows to its height, and back when it goes
    assert_eq!(t.req(3, op::SET_RECT, 5, 0, pos_word(0, SH - 60), size_word(SW as u32, 60))[0], 0);
    t.compose();
    assert_eq!(bottom(&mut t), Some(60));
    // another app in front: the keyboard is not wanted, and shows nothing over it
    t.create(2, 0, Kind::App, 0, 0);
    t.compose();
    assert_eq!(input(&mut t), Some(false));
    assert_eq!(t.req(3, op::TYPE, 0, 0, 30, 1)[0], E_INVAL);
    t.req(1, op::FOCUS, 0, 0, 0, 0);
    t.compose();
    assert_eq!(input(&mut t), Some(true), "back with the app that types");
    // done typing; or the window goes
    assert_eq!(t.req(1, op::INPUT, 0, 0, 0, 0)[0], 0);
    assert_eq!(input(&mut t), Some(false));
    t.req(3, op::SET_RECT, 5, 0, 0, 0);
    t.compose();
    assert_eq!(bottom(&mut t), Some(0));
    t.req(1, op::INPUT, 0, 1, 0, 0);
    assert_eq!(input(&mut t), Some(true));
    t.s.disconnect(1);
    assert_eq!(input(&mut t), Some(false));
}

#[test]
fn recents_from_the_home_screen_its_handle_strip_and_the_home_card() {
    let mut t = T::new();
    t.client(3, true);
    t.create(3, 0, Kind::Wallpaper, 0, 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x0000FF));
    t.create(3, 1, Kind::Home, SW as u32, SH as u32);
    assert_eq!(t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    t.draw(3, 1, &list_fill(SW, SH, 0xFF0000));
    // the handle's strip: over the home screen only when the shell says so
    t.create(3, 2, Kind::Gesture, 0, 0);
    assert_eq!(t.req(3, op::SET_RECT, 2, 0, pos_word(0, SH - 10), size_word(SW as u32, 10))[0], 0);
    t.compose();
    let shown = |t: &mut T, win: u8| t.events(3).into_iter().filter_map(|e| if let Event::Configure { window, state, .. } = e { (window == win).then_some(state & 1 != 0) } else { None }).last();
    t.events(3);
    t.s.pointer(1, Phase::Down, 5, SH - 5);
    t.s.pointer(1, Phase::Up, 5, SH - 5);
    assert!(t.events(3).iter().all(|e| !matches!(e, Event::Pointer { window: 2, .. })), "not there on the home screen yet");
    assert_eq!(t.req(1, op::GESTURE_HOME, 0, 1, 0, 0)[0], E_PERM);
    assert_eq!(t.req(3, op::GESTURE_HOME, 1, 1, 0, 0)[0], E_PERM, "gesture windows only");
    assert_eq!(t.req(3, op::GESTURE_HOME, 2, 1, 0, 0)[0], 0);
    assert_eq!(shown(&mut t, 2), Some(true));
    t.s.pointer(1, Phase::Down, 5, SH - 5);
    assert!(t.events(3).iter().any(|e| matches!(e, Event::Pointer { window: 2, .. })), "the strip takes the touch over the home screen");
    t.s.pointer(1, Phase::Up, 5, SH - 5);
    // the home card: the home screen fitted into it, on the system's glass; nowhere else
    let (cx, cy, cw, ch) = (SW / 4, SH / 4, SW / 2, SH / 2);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 40 << 8 | (op::HOME_CARD as u64) << 16, pos_word(cx, cy), size_word(cw as u32, ch as u32))[0], 0);
    t.compose();
    assert_eq!(t.px(cx + cw / 2, cy + ch / 2), 0xFF0000, "the home screen in the card");
    assert_eq!(t.px(5, 5), 0x0000FF, "only the wallpaper outside it");
    // touches in recents do not reach the home screen in its card
    t.events(3);
    t.s.pointer(1, Phase::Down, cx + cw / 2, cy + ch / 2);
    t.s.pointer(1, Phase::Up, cx + cw / 2, cy + ch / 2);
    assert!(t.events(3).iter().all(|e| !matches!(e, Event::Pointer { window: 1, .. })));
    // its text fades as an app card's does
    let mut l = list_fill(SW, SH, 0x000040);
    l.label(10, 10, metallium_draw::FaceId::Large, 0xFFFFFF, 255, "HHHH").unwrap();
    t.draw(3, 1, &l);
    let full = |fade: u64| (1 | (op::HOME_CARD as u64) << 16, pos_word(0, 0), size_word(SW as u32, SH as u32) | fade << 32);
    let text = |t: &T| (10..60).flat_map(|x| (10..50).map(move |y| (x, y))).map(|(x, y)| t.px(x, y) >> 16).max().unwrap();
    for (fade, lo, hi) in [(0u64, 0xFF, 0xFF), (255, 0, 0x10), (0, 0xFF, 0xFF)] {
        let (a, w1, w2) = full(fade);
        assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
        t.compose();
        let v = text(&t);
        assert!((lo..=hi).contains(&v), "home card fade {fade}: text red {v:#x}");
    }
    // recents goes: the home screen is back where it was
    assert_eq!(t.req(3, op::SHOW_APP, 0, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!(t.px(5, 5), 0x000040);
}

#[test]
fn the_launchers_drawer_goes_into_the_home_card_and_is_told_so() {
    let mut t = T::new();
    t.client(2, false);
    t.s.set_launcher(2, true);
    t.client(3, true);
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x0000FF));
    // the drawer: an overlay of the launcher's, over the lower half
    t.create(2, 1, Kind::Overlay, SW as u32, SH as u32 / 2);
    assert_eq!(t.req(2, op::SET_RECT, 1, 0, pos_word(0, SH / 2), size_word(SW as u32, SH as u32 / 2))[0], 0);
    t.draw(2, 1, &list_fill(SW, SH / 2, 0x00FF00));
    t.compose();
    assert_eq!(t.px(5, SH - 5), 0x00FF00);
    t.events(2);
    let told = |t: &mut T| t.events(2).into_iter().filter_map(|e| if let Event::Configure { window: 1, state, .. } = e { Some(state) } else { None }).last();
    // recents with the home card in the middle: the drawer is in the card, fitted as the screen is, and told it is there
    let (cx, cy, cw, ch) = (SW / 4, SH / 4, SW / 2, SH / 2);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 40 << 8 | (op::HOME_CARD as u64) << 16, pos_word(cx, cy), size_word(cw as u32, ch as u32))[0], 0);
    t.compose();
    assert_eq!(told(&mut t).map(|s| s & 5), Some(5), "shown, in the home card");
    assert_eq!(t.px(cx + cw / 2, cy + ch * 3 / 4), 0x00FF00, "the drawer in the card's lower half");
    assert_ne!(t.px(5, SH - 5), 0x00FF00, "not where it was");
    // an app's card only (no home card): the drawer does not show
    assert_eq!(t.req(3, op::SHOW_APP, 0, 0, 0, 0)[0], 0);
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.compose();
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(cx, cy), size_word(cw as u32, ch as u32))[0], 0);
    t.compose();
    assert_eq!(told(&mut t).map(|s| s & 1), Some(0));
}

#[test]
fn a_closed_or_sliding_drawer_leaves_no_ghost_in_the_home_card() {
    let mut t = T::new();
    t.client(2, false);
    t.s.set_launcher(2, true);
    t.client(3, true);
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x0000FF));
    // the drawer as home has it: a sliding layer (its picture the whole card, kept while it is closed), opened all the way, then closed (no rectangle)
    let (dw, dh) = (SW, SH * 3 / 4);
    t.create(2, 1, Kind::Overlay, dw as u32, dh as u32);
    assert_eq!(t.req(2, op::SET_LAYER, 1, 1 | 20 << 8 | 1 << 16, pos_word(0, SH - dh), size_word(dw as u32, dh as u32))[0], 0);
    assert_eq!(t.req(2, op::SET_RECT, 1, 0, pos_word(0, SH - dh), size_word(dw as u32, dh as u32))[0], 0);
    t.draw(2, 1, &list_fill(dw, dh, 0x00FF00));
    t.compose();
    assert_eq!(t.px(SW / 2, SH - 5), 0x00FF00, "open");
    assert_eq!(t.req(2, op::SET_RECT, 1, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!(t.px(SW / 2, SH - 5), 0x0000FF, "closed");
    let (cx, cy, cw, ch) = (SW / 4, SH / 4, SW / 2, SH / 2);
    let green_in_card = |t: &T| (cx..cx + cw).step_by(4).flat_map(|x| (cy..cy + ch).step_by(4).map(move |y| (x, y))).filter(|&(x, y)| t.px(x, y) == 0x00FF00).count();
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 40 << 8 | (op::HOME_CARD as u64) << 16, pos_word(cx, cy), size_word(cw as u32, ch as u32))[0], 0);
    t.compose();
    assert_eq!(green_in_card(&t), 0, "a closed drawer shows nothing in the card");
    // half way up: its upper part shows, at the bottom of the card, and nothing of it below the card
    assert_eq!(t.req(2, op::SET_RECT, 1, 0, pos_word(0, SH - dh / 2), size_word(dw as u32, dh as u32))[0], 0);
    t.compose();
    assert!(green_in_card(&t) > 0);
    assert_eq!(t.px(cx + cw / 2, cy + ch - 2), 0x00FF00);
    assert_ne!(t.px(cx + cw / 2, cy + ch / 2), 0x00FF00, "only the part on the screen");
    assert!((cy + ch + 2..SH).all(|y| t.px(cx + cw / 2, y) != 0x00FF00), "nothing below the card");
}

#[test]
fn a_closed_drawers_text_is_whole_again_when_it_opens_after_recents() {
    let mut t = T::new();
    t.client(2, false);
    t.s.set_launcher(2, true);
    t.client(3, true);
    t.create(2, 0, Kind::Wallpaper, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x000040));
    // the drawer as home has it (a sliding layer), with white text on it, open, then closed
    let (dw, dh) = (SW, SH * 3 / 4);
    t.create(2, 1, Kind::Overlay, dw as u32, dh as u32);
    assert_eq!(t.req(2, op::SET_LAYER, 1, 1 | 20 << 8 | 1 << 16, pos_word(0, SH - dh), size_word(dw as u32, dh as u32))[0], 0);
    assert_eq!(t.req(2, op::SET_RECT, 1, 0, pos_word(0, SH - dh), size_word(dw as u32, dh as u32))[0], 0);
    let mut l = list_fill(dw, dh, 0x203020);
    l.label(10, 10, metallium_draw::FaceId::Large, 0xFFFFFF, 255, "HHHH").unwrap();
    t.draw(2, 1, &l);
    t.compose();
    let text = |t: &T| (10..60).flat_map(|x| (SH - dh + 10..SH - dh + 50).map(move |y| (x, y))).map(|(x, y)| t.px(x, y) >> 16).max().unwrap();
    assert_eq!(text(&t), 0xFF, "the text shows");
    // the home screen into recents and back, the drawer sliding closed meanwhile: its card faded part way with the drawer open, further with it half way,
    // all the way with it closed, then not at all
    let card = |fade: u64| (1 | (op::HOME_CARD as u64) << 16, pos_word(0, 0), size_word(SW as u32, SH as u32) | fade << 32);
    for (fade, open) in [(100u64, dh), (180, dh / 2), (255, 0), (0, 0)] {
        let r = if open > 0 { (pos_word(0, SH - open), size_word(dw as u32, dh as u32)) } else { (0, 0) };
        assert_eq!(t.req(2, op::SET_RECT, 1, 0, r.0, r.1)[0], 0);
        let (a, w1, w2) = card(fade);
        assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
        t.compose();
    }
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 << 16 | (op::HOME_CARD as u64) << 16, 0, 0)[0], 0);
    t.compose();
    // opened again: its text is whole
    assert_eq!(t.req(2, op::SET_RECT, 1, 0, pos_word(0, SH - dh), size_word(dw as u32, dh as u32))[0], 0);
    t.compose();
    assert_eq!(text(&t), 0xFF, "the text is whole again");
}

#[test]
fn an_apps_menu_goes_into_its_card_and_is_told_how_far_the_card_has_come() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    // the app's menu: a popup over its window, at the middle of the screen
    let (mx, my, mw, mh) = (SW / 4, SH / 4, SW / 2, SH / 2);
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(mw as u32, mh as u32), 1)[0], 0);
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(mx, my), size_word(mw as u32, mh as u32))[0], 0);
    t.draw(1, 1, &list_fill(mw, mh, 0xFF00FF));
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!(t.px(SW / 2, SH / 2), 0xFF00FF);
    t.events(1);
    let told = |t: &mut T| t.events(1).into_iter().filter_map(|e| if let Event::Configure { window: 1, state, .. } = e { Some(state) } else { None }).last();
    // the app's card halfway to its size in recents: the menu with it, in the card's middle, told it is in a card about half of the way
    let rw = recents_card_width(SW);
    let (cw, ch) = ((SW + rw) / 2, SH * 9 / 10);
    let (cx, cy) = ((SW - cw) / 2, (SH - ch) / 2);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(cx, cy), size_word(cw as u32, ch as u32))[0], 0);
    t.compose();
    assert_eq!(t.px(cx + cw / 2, cy + ch / 2), 0xFF00FF, "the menu in the middle of the card");
    assert_eq!(t.px(cx + 4, cy + 4), 0x111111, "the app round it, in its card");
    let k = told(&mut t).and_then(card_progress).expect("in a card");
    assert!((400..=600).contains(&k), "about half of the way: {k}");
    // the card at its size in recents: the whole way
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(10, 10), size_word(rw as u32, ch as u32))[0], 0);
    t.compose();
    assert_eq!(told(&mut t).and_then(card_progress), Some(1000));
    // no touches for it there
    t.s.pointer(1, Phase::Down, cx + cw / 2, cy + ch / 2);
    assert!(!t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })));
}

#[test]
fn an_apps_scrolling_pieces_go_into_its_card_each_where_it_is() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.s.set_front(Some(1));
    // three pieces of a part from py to py + 128, 64 rows each, the content scrolled by 32: their tops at py - 32, py + 32, py + 96; each a colour with a white
    // square (content) at its left
    let py = SH / 4;
    let colors = [0xAA0000u32, 0x00AA00, 0x0000AA];
    for k in 0..3u8 {
        assert_eq!(t.req(1, op::CREATE, 1 + k, Kind::Popup as u64, size_word(SW as u32, 64), 1)[0], 0);
        let mut l = CommandList::new();
        l.fill(DRect::new(0, 0, SW, 64), colors[k as usize]).unwrap();
        l.label(4, 4, metallium_draw::FaceId::Large, 0xFFFFFF, 255, "H").unwrap();
        t.draw(1, 1 + k, &l);
        let top = py - 32 + 64 * k as i32;
        assert_eq!(t.req(1, op::SET_LAYER, 1 + k, 1, pos_word(0, top), size_word(SW as u32, 64))[0], 0);
        assert_eq!(t.req(1, op::SET_RECT, 1 + k, 0, pos_word(0, py), size_word(SW as u32, 128))[0], 0);
    }
    t.compose();
    let at = |t: &T, y: i32| t.px(SW - 5, y);
    assert_eq!((at(&t, py + 5), at(&t, py + 40), at(&t, py + 100), at(&t, py - 5), at(&t, py + 130)), (0xAA0000, 0x00AA00, 0x0000AA, 0x111111, 0x111111));
    // in a card half the screen's size at its top left: each piece where it was, halved, and nothing of a piece outside the part
    for fade in [0u64, 128] {
        let w2 = size_word(SW as u32 / 2, SH as u32 / 2) | fade << 32;
        assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(0, 0), w2)[0], 0);
        t.compose();
        let c = |t: &T, y: i32| t.px(SW / 2 - 4, y / 2);
        assert_eq!((c(&t, py + 6), c(&t, py + 40), c(&t, py + 100)), (0xAA0000, 0x00AA00, 0x0000AA), "fade {fade}: the pieces in the card");
        assert!(c(&t, py - 8) != 0xAA0000 && c(&t, py + 136) != 0x0000AA, "fade {fade}: nothing outside the part");
        // (nothing of what a new picture's memory held: every pixel of the card is one of the colours drawn, the white text, or blends of them)
        let junk = (0..SW / 2).flat_map(|x| (0..SH / 2).map(move |y| (x, y))).filter(|&(x, y)| { let p = t.px(x, y); p >> 16 > 0xC0 && p & 0xFF > 0xC0 && (p >> 8) & 0xFF < 0x40 }).count();
        assert_eq!(junk, 0, "fade {fade}: magenta from undrawn picture memory");
    }
}

#[test]
fn pieces_that_meet_in_a_card_leave_no_gap_between_them() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &CommandList::new());
    t.s.set_front(Some(1));
    // two pieces of one grey, 37 rows each, meeting at row py + 37 of the screen (a place where the card's rounding left a row between them)
    let py = 50;
    for k in 0..2u8 {
        assert_eq!(t.req(1, op::CREATE, 1 + k, Kind::Popup as u64, size_word(SW as u32, 37), 1)[0], 0);
        t.draw(1, 1 + k, &list_fill(SW, 37, 0x404040));
        assert_eq!(t.req(1, op::SET_LAYER, 1 + k, 1, pos_word(0, py + 37 * k as i32), size_word(SW as u32, 37))[0], 0);
        assert_eq!(t.req(1, op::SET_RECT, 1 + k, 0, pos_word(0, py), size_word(SW as u32, 74))[0], 0);
    }
    // a card of an awkward size: every row of the two pieces in it is their grey
    let (cw, ch) = (SW * 7 / 13, SH * 7 / 13);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(3, 5), size_word(cw as u32, ch as u32))[0], 0);
    t.compose();
    let (y0, y1) = (5 + py * ch / SH + 1, 5 + (py + 74) * ch / SH - 1);
    for y in y0..y1 {
        assert_eq!(t.px(3 + cw / 2, y), 0x404040, "row {y} of the card ({y0}..{y1})");
    }
}

#[test]
fn an_apps_part_that_scrolls_is_a_layer_moved_without_drawing_again() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.s.set_front(Some(1));
    // the part: a popup over the app window, its picture twice the part's height (two bands of colour), showing in the middle of the screen
    let (py, ph) = (SH / 4, SH / 2);
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(SW as u32, (py + 2 * ph) as u32), 1)[0], 0);
    let mut l = CommandList::new();
    l.fill(DRect::new(0, py, SW, ph), 0xAA0000).unwrap();
    l.fill(DRect::new(0, py + ph, SW, ph), 0x00AA00).unwrap();
    t.draw(1, 1, &l);
    assert_eq!(t.req(1, op::SET_LAYER, 1, 1, pos_word(0, 0), size_word(SW as u32, (py + 2 * ph) as u32))[0], 0, "an app's own window may be a layer");
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(0, py), size_word(SW as u32, ph as u32))[0], 0);
    t.compose();
    assert_eq!((t.px(5, py + 5), t.px(5, py - 5), t.px(5, py + ph + 5)), (0xAA0000, 0x111111, 0x111111), "the first band, inside the part only");
    t.s.take_stats();
    // scrolled to the second band: the layer moves up, nothing is drawn again
    assert_eq!(t.req(1, op::SET_LAYER, 1, 1, pos_word(0, -ph), size_word(SW as u32, (py + 2 * ph) as u32))[0], 0);
    t.compose();
    assert_eq!((t.px(5, py + 5), t.px(5, py + ph + 5)), (0x00AA00, 0x111111));
    assert_eq!(t.s.take_stats().redrawn_px, 0, "moved, not drawn again");
    // the same move made by the request that moves several at once (back to the first band, then to the second again)
    for (y, shows) in [(0, 0xAA0000), (-ph, 0x00AA00)] {
        let words: Vec<u8> = [1u32, 0, y as u32, size_word(SW as u32, (py + 2 * ph) as u32) as u32].iter().flat_map(|w| w.to_le_bytes()).collect();
        ring::scratch_write(t.s.pages().get(1).unwrap(), &words);
        assert_eq!(t.req(1, op::SET_LAYERS, 1, 1, 0, 0)[0], 0);
        t.compose();
        assert_eq!(t.px(5, py + 5), shows);
    }
    assert_eq!(t.req(1, op::SET_LAYERS, 1, 0, 0, 0)[0], E_INVAL, "no moves");
    // held: no frame is wanted until it is released, or the time is up
    t.compose();
    t.s.animate(1000);
    assert_eq!(t.req(1, op::HOLD, 0, 1, 0, 0)[0], 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x222222));
    assert!(!t.s.needs_frame(), "held");
    assert_eq!(t.req(1, op::HOLD, 0, 0, 0, 0)[0], 0);
    assert!(t.s.needs_frame(), "released");
    assert_eq!(t.req(1, op::HOLD, 0, 1, 0, 0)[0], 0);
    t.s.animate(1000 + op::MAX_HOLD_MS);
    assert!(t.s.needs_frame(), "the time is up");
    assert_eq!(t.req(1, op::SET_LAYERS, 1, op::MAX_LAYER_MOVES as u64 + 1, 0, 0)[0], E_INVAL, "too many");
    // a touch on it is the app window's, in that window's coordinates (which do not move with the scroll)
    t.events(1);
    t.s.pointer(1, Phase::Down, 5, py + 5);
    let e = t.events(1);
    assert!(e.iter().any(|e| matches!(e, Event::Pointer { window: 0, id: 1, phase: Phase::Down, x: 5, .. })) && !e.iter().any(|e| matches!(e, Event::Pointer { window: 1, .. })), "{e:?}");
}

#[test]
fn a_finger_on_an_apps_scrolling_piece_is_the_apps_windows_in_its_steady_coordinates() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.s.set_front(Some(1));
    // a piece of a part from py down, its layer's top at py - 20 (the content scrolled by 20)
    let py = SH / 4;
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(SW as u32, 64), 1)[0], 0);
    t.draw(1, 1, &list_fill(SW, 64, 0x404040));
    assert_eq!(t.req(1, op::SET_LAYER, 1, 1, pos_word(0, py - 20), size_word(SW as u32, 64))[0], 0);
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(0, py), size_word(SW as u32, 128))[0], 0);
    t.compose();
    let _ = t.events(1);
    let app_y = |e: &[Event], ph: Phase| e.iter().find_map(|e| match *e { Event::Pointer { window: 0, phase, y, .. } if phase == ph => Some(y), _ => None });
    let (x0, y0) = t.s.wins.iter().find(|w| w.client == 1 && w.num == 0).map(|w| w.origin()).unwrap();
    t.s.pointer(1, Phase::Down, 10, py + 10);
    assert_eq!(app_y(&t.events(1), Phase::Down), Some(py + 10 - y0), "the app's window has it, not the piece");
    let _ = x0;
    // the piece moves with the content (and is closed): the finger's place stays the app window's, and its lift arrives
    assert_eq!(t.req(1, op::SET_LAYER, 1, 1, pos_word(0, py - 70), size_word(SW as u32, 64))[0], 0);
    t.s.pointer(1, Phase::Move, 10, py + 5);
    assert_eq!(app_y(&t.events(1), Phase::Move), Some(py + 5 - y0));
    assert_eq!(t.req(1, op::DESTROY, 1, 0, 0, 0)[0], 0);
    t.s.pointer(1, Phase::Up, 10, py);
    assert_eq!(app_y(&t.events(1), Phase::Up), Some(py - y0));
}

#[test]
fn an_app_that_asks_for_the_whole_screen_has_no_bars_and_the_shell_is_told() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    assert_eq!(t.req(3, op::SET_INSETS, 0, 0, size_word(30, 20), 0)[0], 0);
    t.create(3, 0, Kind::Gesture, 0, 0);
    t.create(1, 0, Kind::App, 0, 0);
    t.s.set_front(Some(1));
    let cfg = |e: &[Event], win: u8| e.iter().rev().find_map(|e| match *e { Event::Configure { window, state, .. } if window == win => Some(state), _ => None });
    let _ = (t.events(1), t.events(3));
    // only an app window may ask
    assert_eq!(t.req(3, op::SET_FULLSCREEN, 0, 1, 0, 0)[0], E_PERM, "the shell's gesture window is no app window");
    assert_eq!(t.req(1, op::SET_FULLSCREEN, 0, 1, 0, 0)[0], 0);
    let app = cfg(&t.events(1), 0).expect("the app is told");
    assert_eq!(app_insets(app), (0, 0), "no bars over it");
    assert!(cfg(&t.events(3), 0).is_some_and(|s| s & STATE_FULLSCREEN != 0), "the shell hides its bars");
    // recents shows: the bars come back (the shell is told), and so do the app's insets
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(0, 0), size_word(SW as u32 / 2, SH as u32 / 2))[0], 0);
    assert!(cfg(&t.events(3), 0).is_some_and(|s| s & STATE_FULLSCREEN == 0));
    assert_eq!(app_insets(cfg(&t.events(1), 0).unwrap()), (30, 20));
    assert_eq!(t.req(3, op::SHOW_APP, 0, 0, 0, 0)[0], 0);
    let _ = (t.events(1), t.events(3));
    // not any more: the bars as usual
    assert_eq!(t.req(1, op::SET_FULLSCREEN, 0, 0, 0, 0)[0], 0);
    assert_eq!(app_insets(cfg(&t.events(1), 0).unwrap()), (30, 20));
    assert!(cfg(&t.events(3), 0).is_some_and(|s| s & STATE_FULLSCREEN == 0));
}

#[test]
fn a_surfaces_pixels_show_scaled_under_the_windows_list_and_go_with_it() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    // the list: a white bar at the top, see-through elsewhere
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, SW, 20), 0xFFFFFF).unwrap();
    t.draw(1, 0, &l);
    t.s.set_front(Some(1));
    assert_eq!(t.req(1, op::SURFACE, 0, 1, size_word(0, 10), 0)[0], E_INVAL, "no size");
    let r = t.req(1, op::SURFACE, 0, 1, size_word(4, 2), 0);
    assert_eq!(r[0], 0);
    let key = t.s.wins.iter().find(|w| w.client == 1 && w.num == 0).unwrap().id;
    // 4 x 2 pixels: red on the left half, blue on the right
    let px = t.s.pages.surface(key).unwrap();
    for y in 0..2 {
        for x in 0..4 {
            px[y * 4 + x] = if x < 2 { 0xFF0000 } else { 0x0000FF };
        }
    }
    // nothing shows until it is shown; then scaled into 40 x 40 at (10, 10), under the list's bar
    t.compose();
    assert_ne!(t.px(15, 30), 0xFF0000);
    assert_eq!(t.req(1, op::SURFACE_SHOW, 0, 1, pos_word(10, 10), size_word(40, 40))[0], 0);
    // (what the app writes after showing does not change what shows)
    t.s.pages.surface(key).unwrap()[0] = 0x00FF00;
    t.compose();
    assert_eq!((t.px(15, 30), t.px(45, 30)), (0xFF0000, 0x0000FF), "the pixels scaled into their place");
    assert_eq!(t.px(15, 15), 0xFFFFFF, "under the list");
    assert!(t.events(1).contains(&Event::FrameDone { window: 0 }));
    // the surface goes with its window
    assert_eq!(t.req(1, op::DESTROY, 0, 0, 0, 0)[0], 0);
    assert!(t.s.pages.surface(key).is_none());
    // only app windows have one
    t.client(3, true);
    t.create(3, 0, Kind::Overlay, 0, 0);
    assert_eq!(t.req(3, op::SURFACE, 0, 1, size_word(4, 2), 0)[0], E_PERM);
}

#[test]
fn the_home_screen_stays_until_the_app_has_drawn_and_a_late_step_does_not_jump() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(3, 0, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00AA00));
    t.s.set_front(None);
    t.s.animate(1000);
    // the app is asked for and its window is there, with nothing in it yet
    t.create(1, 0, Kind::App, 0, 0);
    t.s.set_front(Some(1));
    for now in [1500, 1516, 1900] {
        t.s.animate(now);
        t.compose();
        assert_eq!(t.px(5, 5), 0x00AA00, "the home screen, whole, at {now}");
    }
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    assert!(t.s.animate(5000), "a long wait before this step, and it is still only one step");
    t.compose();
    assert_ne!(t.px(5, 5), 0xAA0000, "not there at once");
    let mut now = 5000;
    while t.s.animate(now) {
        now += 16;
        assert!(now < 6000, "it must end");
    }
    t.compose();
    assert_eq!(t.px(5, 5), 0xAA0000);
}

#[test]
fn from_one_app_to_another_there_is_no_fade() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    t.s.set_front(Some(1));
    t.s.animate(1000);
    // the other app's window is there with nothing in it: the first stays, whole
    t.create(2, 0, Kind::App, 0, 0);
    t.s.set_front(Some(2));
    for now in [1016, 1032] {
        t.s.animate(now);
        t.compose();
        assert_eq!(t.px(5, 5), 0xAA0000, "the first app, whole, at {now}");
    }
    t.draw(2, 0, &list_fill(SW, SH, 0x0000AA));
    t.s.animate(1048);
    t.compose();
    assert_eq!(t.px(5, 5), 0x0000AA, "the second app, at once");
    assert!(!t.s.animate(1064));
    // and back, both drawn
    t.s.set_front(Some(1));
    t.s.animate(1080);
    t.compose();
    assert_eq!(t.px(5, 5), 0xAA0000);
}

#[test]
fn the_card_being_opened_grows_over_the_other_cards() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0x222222));
    // (the second app's scrolled part, over its window)
    t.req(2, op::CREATE, 1, Kind::Popup as u64, size_word(SW as u32, SH as u32), 1);
    t.req(2, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(2, 1, &list_fill(SW, SH, 0x333333));
    t.s.set_front(Some(2));
    let card = |task: u64, r: (i32, i32, u32, u32)| (1 | 20 << 8 | task << 16, pos_word(r.0, r.1), size_word(r.2, r.3));
    let (a, w1, w2) = card(2, (10, 50, 80, 120));
    assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
    // the other card, tapped, on its way to the whole screen: over the first one's
    let (a, w1, w2) = card(1, (0, 0, SW as u32, SH as u32));
    assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!(t.px(50, 110), 0x111111);
}

#[test]
fn an_app_swiped_away_in_recents_does_not_come_back_while_it_closes() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(3, 0, Kind::Home, SW as u32, SH as u32);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00AA00));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    t.s.set_front(Some(1));
    let card = |y: i32| (1 | 20 << 8 | 1u64 << 16, pos_word(10, y), size_word(80, 120));
    let (a, w1, w2) = card(50);
    assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
    // swiped up off the screen, its card taken away, then recents: the program is still in front
    let (a, w1, w2) = card(-130);
    assert_eq!(t.req(3, op::SHOW_APP, 0, a, w1, w2)[0], 0);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1u64 << 16, 0, 0)[0], 0);
    assert_eq!(t.req(3, op::SHOW_APP, 0, 0, 0, 0)[0], 0);
    t.compose();
    assert_eq!(t.px(SW / 2, SH / 2), 0x00AA00, "the home screen, not the app");
    // brought to the front again, it shows
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!(t.px(SW / 2, SH / 2), 0xAA0000);
}

#[test]
fn an_apps_new_page_moves_in_with_black_where_it_has_not_reached() {
    let mut t = T::new();
    t.client(1, true);
    t.create(1, 0, Kind::Wallpaper, SW as u32, SH as u32);
    t.req(1, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(1, 0, &list_fill(SW, SH, 0x0000FF));
    assert_eq!(t.req(1, op::TRANSITION, 0, op::TRANSITION_FORWARD, 0, 0)[0], E_INVAL, "only an app's window has pages");
    t.client(2, false);
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0xFF0000));
    for now in 0..40 {
        t.s.animate(1000 + now * 20);
    }
    t.compose();
    assert_eq!(t.px(5, 150), 0xFF0000);
    for (way, bare, covered) in [(op::TRANSITION_FORWARD, (5, 150), (SW - 5, 150)), (op::TRANSITION_BACK, (SW - 5, 150), (5, 150)), (op::TRANSITION_RISE, (100, 5), (100, SH - 5))] {
        assert_eq!(t.req(2, op::TRANSITION, 0, way, 0, 0)[0], 0);
        // (nothing moves until the new page has come)
        assert!(!t.s.animate(5000));
        t.draw(2, 0, &list_fill(SW, SH, 0x00FF00));
        assert!(t.s.animate(6000));
        t.compose();
        assert_eq!(t.px(bare.0, bare.1), 0x000000, "way {way}: black where the page is not yet");
        assert_eq!(t.px(covered.0, covered.1), 0x00FF00);
        let mut now = 6000;
        while t.s.animate(now) {
            now += 20;
            assert!(now < 7000, "way {way} arrives");
        }
        t.compose();
        assert_eq!(t.px(bare.0, bare.1), 0x00FF00, "way {way}: arrived");
        t.draw(2, 0, &list_fill(SW, SH, 0xFF0000));
    }
}

#[test]
fn a_page_drawn_again_while_it_moves_in_goes_on_from_where_it_is() {
    let mut t = T::new();
    t.client(2, false);
    t.create(2, 0, Kind::App, 0, 0);
    t.draw(2, 0, &list_fill(SW, SH, 0xFF0000));
    for now in 0..40 {
        t.s.animate(1000 + now * 20);
    }
    t.compose();
    let app = t.s.wins.iter().position(|w| w.kind == Kind::App).unwrap();
    for way in [op::TRANSITION_FORWARD, op::TRANSITION_BACK, op::TRANSITION_RISE, op::TRANSITION_FADE] {
        assert_eq!(t.req(2, op::TRANSITION, 0, way, 0, 0)[0], 0);
        t.draw(2, 0, &list_fill(SW, SH, 0x00FF00));
        // (the page changes again on its way: the keyboard goes and gives it more room, a status line says something new)
        let (mut now, mut far, mut steps) = (6000, i32::MAX, 0);
        while t.s.animate(now) {
            let (dx, dy) = t.s.slide_offset(app);
            let left = dx.abs() + dy.abs();
            assert!(left <= far, "way {way}: {left} px to go after {far}: the page jumped back");
            far = left;
            t.draw(2, 0, &list_fill(SW, SH, 0x00FF00 + steps + 1));
            now += 20;
            steps += 1;
            assert!(steps < 30, "way {way} arrives");
        }
        assert_eq!(t.s.slide_offset(app), (0, 0));
        t.draw(2, 0, &list_fill(SW, SH, 0xFF0000));
    }
}

#[test]
fn a_child_without_developer_options_cannot_reach_its_switches_by_asking() {
    let mut t = T::new();
    t.client(2, false);
    t.s.set_settings(2, true);
    t.s.set_usb_control(Some(false));
    t.s.set_limits(metallium_window_proto::child::DEVELOPER);
    // USB control on and off, fastboot, restart, shut down, the logs on and off
    for arg in [0, 1, 6, 7, 8, 9, 10] {
        assert_eq!(t.req(2, op::USB_CONTROL, 0, arg, 0, 0)[0], E_PERM, "{arg}");
    }
    assert!(t.s.take_usb_control().is_none() && !t.s.take_boot_loader() && t.s.take_power().is_none());
    // asking how they stand is fine
    assert_eq!(t.req(2, op::USB_CONTROL, 0, 2, 0, 0)[0], 0);
    t.s.set_limits(0);
    assert_eq!(t.req(2, op::USB_CONTROL, 0, 1, 0, 0)[0], 0);
    assert_eq!(t.s.take_usb_control(), Some(true));
}

#[test]
fn the_time_zone_is_anyones_to_read_and_the_settings_apps_to_choose() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.s.set_settings(2, true);
    assert_eq!(t.req(1, op::TIME_ZONE, 0, 0, 0, 0)[..2], [0, 0]);
    assert_eq!(t.req(1, op::TIME_ZONE, 0, 1, 17, 0)[0], E_PERM);
    assert!(t.s.take_zone().is_none());
    assert_eq!(t.req(2, op::TIME_ZONE, 0, 1, 17, 0)[0], 0);
    assert_eq!((t.s.take_zone(), t.s.zone()), (Some(17), 17));
    assert_eq!(t.req(1, op::TIME_ZONE, 0, 0, 0, 0)[..2], [0, 17]);
    // (what the machine kept, taken at start, is not a choice to keep again)
    t.s.load_zone(9);
    assert!(t.s.zone() == 9 && t.s.take_zone().is_none());
}

#[test]
fn the_time_is_set_by_hand_only_by_the_settings_app_with_the_network_off() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.s.set_settings(2, true);
    for (arg, v) in [(0, 0), (1, 0), (2, 1_800_000_000)] {
        assert_eq!(t.req(1, op::TIME_SET, 0, arg, v, 0)[0], E_PERM, "{arg}");
    }
    assert_eq!(t.req(2, op::TIME_SET, 0, 0, 0, 0)[..2], [0, 1]);
    // (not while the network gives the time)
    assert_eq!(t.req(2, op::TIME_SET, 0, 2, 1_800_000_000, 0)[0], E_INVAL);
    assert_eq!(t.req(2, op::TIME_SET, 0, 1, 0, 0)[0], 0);
    assert_eq!(t.req(2, op::TIME_SET, 0, 0, 0, 0)[..2], [0, 0]);
    assert_eq!(t.req(2, op::TIME_SET, 0, 2, 1_800_000_000, 0)[0], 0);
    assert_eq!(t.req(2, op::TIME_SET, 0, 2, 5, 0)[0], E_INVAL);
    assert_eq!(t.s.take_time_wants(), [(false, 0), (true, 1_800_000_000)]);
    assert!(t.s.take_time_wants().is_empty());
}

#[test]
fn only_an_apps_own_page_can_be_pulled_down() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.create(3, 0, Kind::Overlay, 10, 10);
    assert_eq!(t.req(1, op::PULL, 0, 100 | 200 << 16, 0, 0)[0], 0);
    let app = |t: &T| t.s.wins.iter().find(|w| w.kind == Kind::App).map(|w| w.pull);
    assert_eq!(app(&t).map(|p| p.0), Some(100));
    assert!(app(&t).is_some_and(|p| p.1 > 0 && p.1 <= 200), "not further than a part of the screen");
    assert_eq!(t.req(3, op::PULL, 0, 100 | 200 << 16, 0, 0)[0], E_PERM);
    assert_eq!(t.req(1, op::PULL, 0, 0, 0, 0)[0], 0);
    assert_eq!(app(&t), Some((0, 0)));
}

#[test]
fn an_apps_card_in_recents_keeps_the_wallpaper_where_its_page_is_open() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    // (two colours the same: the system's wallpaper is then one flat colour)
    let colour = Theme::color(210, 50);
    t.s.load_theme(Theme { color_a: colour, color_b: colour, ..Theme::default() }.pack());
    let wall = Theme::rgb(colour);
    t.draw(3, 0, &list_fill(SW, SH, wall));
    t.create(1, 0, Kind::App, 0, 0);
    // (the page over the lower half only: the upper half is open, as under a Magic button)
    let mut l = CommandList::new();
    l.fill(DRect::new(0, SH / 2, SW, SH / 2), 0x111111).unwrap();
    t.draw(1, 0, &l);
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!(t.px(50, 40), wall);
    let (w1, w2) = (pos_word(10, 40), size_word(80, 120));
    assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 20 << 8 | 1 << 16, w1, w2)[0], 0);
    t.compose();
    assert_eq!((t.px(50, 60), t.px(50, 140), t.px(5, 5)), (wall, 0x111111, 0), "the card has the wallpaper behind the page; round it, black");
}

#[test]
fn particles_drift_over_the_wallpaper_and_never_over_a_page() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x000000));
    t.create(1, 0, Kind::App, 0, 0);
    // (the page over the lower half only)
    let mut l = CommandList::new();
    l.fill(DRect::new(0, SH / 2, SW, SH / 2), 0x111111).unwrap();
    t.draw(1, 0, &l);
    t.s.set_front(Some(1));
    let lit = |t: &T, y0: i32, y1: i32, ground: u32| (y0..y1).flat_map(|y| (0..SW).map(move |x| (x, y))).filter(|&(x, y)| t.px(x, y) != ground).count();
    let mut seen = 0;
    for step in 1..200u64 {
        t.s.animate(step * 500);
        t.compose();
        assert_eq!(lit(&t, SH / 2, SH, 0x111111), 0, "none over the page");
        seen += lit(&t, 0, SH / 2, 0);
    }
    assert!(seen > 0, "on in the system's own look");
    let w = Theme { flags: Theme::NO_PARTICLES, particle_direction: 6, particle_speed: 200, ..Theme::default() }.pack();
    assert_eq!(t.req(3, op::SET_THEME, 0, 0, w[0], w[1])[0], 0);
    assert_eq!(t.req(3, op::SET_THEME, 0, 1, w[2], w[3])[0], 0);
    t.compose();
    for step in 200..260u64 {
        t.s.animate(step * 500);
        t.compose();
        assert_eq!(lit(&t, 0, SH / 2, 0), 0, "none once switched off");
    }
}

#[test]
fn the_screen_goes_off_when_left_alone_and_the_power_key_brings_it_back() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x222222));
    t.s.set_front(Some(1));
    t.s.animate(1000);
    t.s.set_screen_timeout(60);
    t.s.animate(60_000);
    assert_eq!(t.s.take_screen(), None);
    // (a touch starts the count again)
    t.s.pointer(1, Phase::Down, 10, 10);
    t.s.pointer(1, Phase::Up, 10, 10);
    t.s.animate(119_000);
    assert_eq!(t.s.take_screen(), None);
    t.s.animate(120_000);
    assert_eq!(t.s.take_screen(), Some(false));
    assert!(!t.s.needs_frame(), "nothing is drawn while off");
    // (nor do touches and the volume's neighbours reach anybody)
    t.events(1);
    t.s.pointer(2, Phase::Down, 10, 10);
    assert!(t.events(1).is_empty());
    t.s.key(crate::KEY_POWER, true, 0);
    assert_eq!(t.s.take_screen(), Some(true));
    assert!(t.s.needs_frame());
    // (the finger that came down while off is still nobody's)
    t.s.pointer(2, Phase::Move, 20, 20);
    t.s.pointer(2, Phase::Up, 20, 20);
    assert!(!t.events(1).iter().any(|e| matches!(e, Event::Pointer { .. })));
    // (and the power key turns it off at once)
    t.s.key(crate::KEY_POWER, false, 0);
    assert_eq!(t.s.take_screen(), None);
    t.s.key(crate::KEY_POWER, true, 0);
    assert_eq!(t.s.take_screen(), Some(false));
}

#[test]
fn particles_drift_over_magic_a_window_paints_itself_but_clear_of_its_marks() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    // (a black picture as the window's copy of the wallpaper)
    assert_eq!(t.req(1, op::IMAGE_BEGIN, 0, metallium_window_proto::MAGIC_IMAGE as u64, 20, 20)[0], 0);
    ring::scratch_write(t.s.pages().get(1).unwrap(), &[0u8; 1600]);
    assert_eq!(t.req(1, op::IMAGE_CHUNK, 0, 1600, 0, 0)[0], 0);
    assert_eq!(t.req(1, op::IMAGE_COMMIT, 0, 0, 0, 0)[0], 0);
    // a page that is grey, its upper half Magic, with a white square of text's kind (a polygon) in the middle of that
    let mut l = list_fill(SW, SH, 0x222222);
    l.blit_scaled(metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), DRect::new(0, 0, SW, SH / 2), 0, 255).unwrap();
    let (a, b) = (60 * 16, 120 * 16);
    l.poly(&[(a, 16 * 16), (b, 16 * 16), (b, 70 * 16), (a, 70 * 16)], 0xFFFFFF, 255).unwrap();
    // (and its left part painted over, as the shade's black covers the picture but for its tiles)
    l.fill(DRect::new(0, 0, 40, SH / 2), 0x222222).unwrap();
    t.draw(1, 0, &l);
    t.s.set_front(Some(1));
    let mut seen = 0;
    for step in 1..400u64 {
        t.s.animate(step * 500);
        t.compose();
        for y in 0..SH {
            for x in 0..SW {
                if x >= 61 && x < 119 && y >= 17 && y < 69 {
                    assert_eq!(t.px(x, y), 0xFFFFFF, "never over what is written there");
                } else if y >= SH / 2 || x < 40 {
                    assert_eq!(t.px(x, y), 0x222222, "never over the page");
                } else {
                    seen += (t.px(x, y) != 0) as usize;
                }
            }
        }
    }
    assert!(seen > 0, "they show on the Magic");
}

#[test]
fn particles_wait_for_the_home_screens_tiles_and_rest_when_told() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    // (a plain black one of the window's own, so that only the particles light the screen)
    t.draw(3, 0, &list_fill(SW, SH, 0x000000));
    let lit = |t: &T| (0..SH).flat_map(|y| (0..SW).map(move |x| (x, y))).filter(|&(x, y)| t.px(x, y) != 0).count();
    // (home's page, still loading: black all over)
    assert_eq!(t.create(3, 1, Kind::Home, SW as u32, SH as u32), 0);
    t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 1, &list_fill(SW, SH, 0x000000));
    let mut step = 0;
    let mut run = |t: &mut T, n: u64| {
        let mut most = 0;
        for _ in 0..n {
            step += 1;
            t.s.animate(step * 500);
            t.compose();
            most = most.max(lit(t));
        }
        most
    };
    assert_eq!(run(&mut t, 20), 0, "nothing before the tiles");
    // (its tiles come: a place left open in the page)
    let mut l = CommandList::new();
    l.fill(DRect::new(0, SH / 2, SW, SH / 2), 0x000000).unwrap();
    t.draw(3, 1, &l);
    t.compose();
    assert_eq!(lit(&t), 0, "nor at once when they draw");
    assert!(run(&mut t, 40) > 0, "they come after");
    t.s.rest_particles(10_000);
    t.s.take_particles_frame();
    t.s.animate(step * 500 + 3000);
    assert!(!t.s.take_particles_frame(), "no frame is asked for while they rest");
}

#[test]
fn a_window_with_magic_under_it_shows_the_wallpaper_not_the_app() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    // (two colours the same: the system's wallpaper is then one flat colour)
    let colour = Theme::color(210, 50);
    t.s.load_theme(Theme { color_a: colour, color_b: colour, ..Theme::default() }.pack());
    let wall = Theme::rgb(colour);
    t.draw(3, 0, &list_fill(SW, SH, wall));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    // (a strip over the app, nothing drawn in it)
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(SW as u32, 20), 1)[0], 0);
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, 20))[0], 0);
    t.draw(1, 1, &CommandList::new());
    t.s.set_front(Some(1));
    t.compose();
    assert_eq!((t.px(50, 10), t.px(50, 60)), (0x111111, 0x111111));
    assert_eq!(t.req(1, op::MAGIC_UNDER, 1, 1, 0, 0)[0], 0);
    t.compose();
    assert_eq!((t.px(50, 10), t.px(50, 60)), (wall, 0x111111));
}

#[test]
fn what_the_lock_screen_leaves_open_shows_the_wallpaper_never_the_session() {
    let mut t = T::new();
    t.client(1, false);
    t.client(2, false);
    t.client(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x3366CC));
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.s.set_front(Some(1));
    t.s.set_lockscreen(2, true);
    assert_eq!(t.create(2, 0, Kind::Lock, SW as u32, SH as u32), 0);
    assert_eq!(t.req(2, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    // (black over the lower half only: the upper half is open, as at a button)
    let mut l = CommandList::new();
    l.fill(DRect::new(0, SH / 2, SW, SH / 2), 0x000000).unwrap();
    t.draw(2, 0, &l);
    t.compose();
    assert_eq!((t.px(50, 40), t.px(50, SH - 5)), (0x3366CC, 0x000000));
}

#[test]
fn where_a_wallpaper_window_blits_the_magic_picture_the_drifting_colours_show() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    let mut l = list_fill(SW, SH, 0x00FF00);
    l.blit_scaled(metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), DRect::new(0, 0, SW, SH / 2), 0, 255).unwrap();
    assert_eq!(t.draw(3, 0, &l), 0);
    let colour = Theme::color(200, 40);
    let look = Theme { color_a: colour, color_b: colour, ..Theme::default() };
    t.s.load_theme(look.pack());
    let (mut soft, mut buf) = (SoftScene::default(), std::vec![0u32; (SW * SH) as usize]);
    assert!(t.s.compose_scene(&mut SoftFrame { soft: &mut soft, buf: &mut buf, stride: SW as usize, size: (SW, SH) }));
    let at = |y: i32| buf[(y * SW + 30) as usize] & 0xFF_FFFF;
    assert_eq!((at(20), at(SH - 20)), (Theme::rgb(colour), 0x00FF00), "the system's wallpaper where it is blitted, the window's own elsewhere");
}

#[test]
fn magic_letters_cut_the_page_and_the_wallpaper_shows_through_them() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    // a black page with a square symbol drawn as Magic in it, over a plain green wallpaper of the launcher's
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x00FF00));
    let mut l = list_fill(SW, SH, 0x000000);
    let square = [(10 * 16, 10 * 16), (60 * 16, 10 * 16), (60 * 16, 60 * 16), (10 * 16, 60 * 16)];
    l.poly(&square, Theme::MAGIC_INK, 255).unwrap();
    assert_eq!(t.draw(1, 0, &l), 0);
    t.s.set_front(Some(1));
    let (mut soft, mut buf) = (SoftScene::default(), std::vec![0u32; (SW * SH) as usize]);
    assert!(t.s.compose_scene(&mut SoftFrame { soft: &mut soft, buf: &mut buf, stride: SW as usize, size: (SW, SH) }));
    let at = |x: i32, y: i32| buf[(y * SW + x) as usize] & 0xFFFFFF;
    assert_eq!(at(100, 100), 0x000000, "the page");
    let inside = at(35, 35);
    // the wallpaper's green, lifted toward white
    assert!((inside >> 8 & 255) > 240 && (90..=140).contains(&(inside >> 16 & 255)) && (inside >> 16 & 255) == (inside & 255), "{inside:06x}");
}

#[test]
fn a_locked_screen_never_draws_the_app_that_was_open() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &stripes(SW, SH));
    t.s.set_front(Some(1));
    t.s.set_lockscreen(3, true);
    assert_eq!(t.create(3, 0, Kind::Lock, 0, 0), 0);
    for ms in (1000..2000).step_by(16) {
        t.s.animate(ms);
    }
    let app = t.s.wins.iter().position(|w| w.kind == Kind::App).unwrap();
    assert!(t.s.draw_order().contains(&app));
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    assert!(!t.s.draw_order().contains(&app), "not for one frame");
    for ms in (2000..3000).step_by(16) {
        t.s.animate(ms);
    }
    assert!(!t.s.draw_order().contains(&app));
}

#[test]
fn a_tile_leaving_takes_the_wallpaper_with_it() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    // (a flat wallpaper, painted by the system behind the window's Magic)
    let colour = Theme::color(210, 50);
    t.s.load_theme(Theme { color_a: colour, color_b: colour, flags: Theme::NO_PARTICLES, ..Theme::default() }.pack());
    let mut l = CommandList::new();
    l.blit_scaled(metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), DRect::new(0, 0, SW, SH), 0, 255).unwrap();
    assert_eq!(t.draw(3, 0, &l), 0);
    // (home over it: black, the left half open as a tile is)
    assert_eq!(t.create(3, 1, Kind::Home, SW as u32, SH as u32), 0);
    t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    let mut home = CommandList::new();
    home.fill(DRect::new(SW / 2, 0, SW / 2, SH), 0x000000).unwrap();
    t.draw(3, 1, &home);
    t.s.animate(1000);
    t.compose();
    let shown = t.px(SW / 4, SH / 2);
    assert_ne!(shown, 0);
    // (a tile over the left half sets off; a little way into its turn it still shows the wallpaper, not black)
    assert_eq!(t.req(3, op::LEAVE_TILE, 1, op::LEAVE_GO, pos_word(0, 0), size_word((SW / 2) as u32, SH as u32))[0], 0);
    t.s.animate(1016);
    t.s.animate(1116);
    t.compose();
    assert_eq!(t.px(SW / 8, SH / 2), shown);
    // (home is fading as the app starts: the background is not, it is the tiles' to show)
    let home = t.s.wins.iter().position(|w| w.kind == Kind::Home).unwrap();
    t.s.wins[home].veil = 250;
    t.s.dirty = true;
    t.compose();
    assert_eq!(t.px(SW / 8, SH / 2), shown, "while home fades");
    t.s.wins[home].veil = 0;
    // (many tiles: the background is made once, and the entries do not run out)
    for k in 0..40 {
        let flags = if k == 39 { op::LEAVE_GO } else { 0 };
        t.req(3, op::LEAVE_TILE, 1, flags, pos_word(k % 5 * (SW / 5), k / 5 * (SH / 8)), size_word((SW / 5) as u32, (SH / 8) as u32));
    }
    t.s.animate(1200);
    t.s.animate(1300);
    // (with particles, as large as they get)
    t.s.load_theme(Theme { color_a: colour, color_b: colour, particle_size: 600, ..Theme::default() }.pack());
    t.s.particles_ready = true;
    let mut entries = Vec::new();
    let mut f = SoftFrame { soft: &mut t.soft, buf: &mut t.buf, stride: SW as usize, size: (SW, SH) };
    assert!(t.s.wave_entries(&mut f, &mut entries));
    let made = t.s.wave_made.len();
    assert!(made > 20, "the particles are in the background's picture: {made}");
    assert!(made + entries.len() < 256, "{}", made + entries.len());
    // (no particle or wallpaper cut to a tile: only fills, and the tiles' parts of the pictures, turned)
    assert!(entries.iter().all(|e| matches!(e[0] & 0xFF, 0 | 4)), "nothing flat over the tiles");
}

#[test]
fn a_grid_of_magic_squares_has_each_particle_whole_and_once_under_the_writing() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x000000));
    assert_eq!(t.create(3, 1, Kind::Home, SW as u32, SH as u32), 0);
    t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    // (black, with many small squares of Magic painted into it, as the letters' grid)
    let mut l = list_fill(SW, SH, 0x000000);
    for k in 0..48 {
        l.blit_scaled(metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), DRect::new(k % 6 * (SW / 6), k / 6 * (SH / 8), SW / 6 - 2, SH / 8 - 2), 0, 255).unwrap();
    }
    t.draw(3, 1, &l);
    for step in 1..20 {
        t.s.animate(step * 500);
        t.compose();
    }
    let home = t.s.wins.iter().position(|w| w.kind == Kind::Home).unwrap();
    let mut entries = Vec::new();
    let mut f = SoftFrame { soft: &mut t.soft, buf: &mut t.buf, stride: SW as usize, size: (SW, SH) };
    assert!(t.s.window_particles(&mut f, home, (0, 0), crate::Rect::new(0, 0, SW, SH), None, &mut entries));
    assert!(!entries.is_empty() && entries.len() <= 100, "one for each particle at most, however many squares: {}", entries.len());
}

#[test]
fn slow_particles_sway_slowly_too_and_still_ones_not_at_all() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x000000));
    for (speed, most) in [(1u8, 2_000u64), (Theme::PARTICLES_STILL, 0)] {
        t.s.load_theme(Theme { particle_speed: speed, wall_speed: 0, ..Theme::default() }.pack());
        let before = t.s.particles_sway;
        // (ten seconds: at 1 % the sway gets as far as a tenth of a second's at 100 %)
        for step in 1..=150 {
            t.s.animate(100_000 * speed as u64 + step * 66);
        }
        assert!((t.s.particles_sway - before) / 100 <= most / 10, "speed {speed}: {}", t.s.particles_sway - before);
    }
}

#[test]
fn particles_stay_inside_the_magic_of_a_window_that_is_see_through_round_it() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x000000));
    assert_eq!(t.create(3, 1, Kind::Home, SW as u32, SH as u32), 0);
    t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    // (one tile of Magic and nothing else, as the tile that is unpinned)
    let tile = DRect::new(SW / 4, SH / 4, SW / 4, SH / 8);
    let mut l = CommandList::new();
    l.blit_scaled(metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), tile, 0, 255).unwrap();
    t.draw(3, 1, &l);
    t.s.load_theme(Theme { particle_size: 600, ..Theme::default() }.pack());
    t.s.animate(1000);
    t.compose();
    t.s.particles_ready = true;
    let home = t.s.wins.iter().position(|w| w.kind == Kind::Home).unwrap();
    let mut seen = 0;
    for step in 0..40 {
        t.s.particles_way = (step * 40_000_000, step * 60_000_000);
        let mut entries = Vec::new();
        let mut f = SoftFrame { soft: &mut t.soft, buf: &mut t.buf, stride: SW as usize, size: (SW, SH) };
        assert!(t.s.window_particles(&mut f, home, (0, 0), crate::Rect::new(0, 0, SW, SH), None, &mut entries));
        for e in &entries {
            let (x, y, w, h) = ((e[3] & 0xFFFF) as i32, (e[3] >> 16) as i32, (e[5] & 0xFFFF) as i32, (e[5] >> 16) as i32);
            assert!(x >= tile.x && y >= tile.y && x + w <= tile.x + tile.w && y + h <= tile.y + tile.h, "outside the tile: {x} {y} {w} {h}");
            seen += 1;
        }
    }
    assert!(seen > 0);
}

#[test]
fn particles_stay_inside_a_small_window_that_paints_the_whole_wallpaper() {
    let mut t = T::new();
    t.client(3, true);
    t.s.set_launcher(3, true);
    assert_eq!(t.create(3, 0, Kind::Wallpaper, SW as u32, SH as u32), 0);
    t.draw(3, 0, &list_fill(SW, SH, 0x000000));
    // (a window the size of a tile, which paints the screen's whole wallpaper, moved to where it lies: the tile that is pinned or unpinned)
    let tile = crate::Rect::new(SW / 4, SH / 4, SW / 4, SH / 8);
    assert_eq!(t.create(3, 1, Kind::Home, SW as u32, SH as u32), 0);
    // (as the home app has it: the window is the view, its picture a layer the size of the tile at the tile's place)
    assert_eq!(t.req(3, op::SET_RECT, 1, 0, pos_word(0, 0), size_word(SW as u32, SH as u32))[0], 0);
    assert_eq!(t.req(3, op::SET_LAYER, 1, 1, pos_word(tile.x, tile.y), size_word(tile.w as u32, tile.h as u32))[0], 0);
    let mut l = CommandList::new();
    l.blit_scaled(metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), DRect::new(-tile.x, -tile.y, SW, SH), 0, 255).unwrap();
    t.draw(3, 1, &l);
    t.s.load_theme(Theme { particle_size: 600, ..Theme::default() }.pack());
    t.s.animate(1000);
    t.compose();
    t.s.particles_ready = true;
    let home = t.s.wins.iter().position(|w| w.kind == Kind::Home).unwrap();
    let mut seen = 0;
    for step in 0..40 {
        t.s.particles_way = (step * 40_000_000, step * 60_000_000);
        let mut entries = Vec::new();
        let mut f = SoftFrame { soft: &mut t.soft, buf: &mut t.buf, stride: SW as usize, size: (SW, SH) };
        let (at, shows, _) = t.s.scene_place(home);
        assert!(t.s.window_particles(&mut f, home, at, shows, None, &mut entries));
        for e in &entries {
            let (x, y, w, h) = ((e[3] & 0xFFFF) as i32, (e[3] >> 16) as i32, (e[5] & 0xFFFF) as i32, (e[5] >> 16) as i32);
            assert!(x >= tile.x && y >= tile.y && x + w <= tile.right() && y + h <= tile.bottom(), "outside the tile: {x} {y} {w} {h}");
            seen += 1;
        }
    }
    assert!(seen > 0);
}

#[test]
fn a_card_shows_no_seam_round_the_part_of_its_app_that_scrolls() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    // (the app's page black, left open where its part that scrolls is, which brings its own black page)
    let area = crate::Rect::new(0, SH / 5, SW - SW / 9, SH / 2);
    t.create(1, 0, Kind::App, 0, 0);
    let mut page = CommandList::new();
    for r in [DRect::new(0, 0, SW, area.y), DRect::new(0, area.bottom(), SW, SH - area.bottom()), DRect::new(area.right(), area.y, SW - area.right(), area.h)] {
        page.fill(r, 0).unwrap();
    }
    t.draw(1, 0, &page);
    t.s.set_front(Some(1));
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(area.w as u32, area.h as u32), 1)[0], 0);
    t.draw(1, 1, &list_fill(area.w, area.h, 0));
    assert_eq!(t.req(1, op::SET_LAYER, 1, 1, pos_word(area.x, area.y), size_word(area.w as u32, area.h as u32))[0], 0);
    assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(area.x, area.y), size_word(area.w as u32, area.h as u32))[0], 0);
    let mut now = 0;
    // (cards of every size about the one recents has: the edges fall between pixels in one way or another)
    for d in 0..12 {
        let card = crate::Rect::new(SW / 6, SH / 6, SW * 2 / 3 + d, SH * 2 / 3 + d);
        assert_eq!(t.req(3, op::SHOW_APP, 0, 1 | 1 << 16, pos_word(card.x, card.y), size_word(card.w as u32, card.h as u32))[0], 0);
        for _ in 0..600 {
            now += 1;
            t.s.animate(now);
        }
        t.s.dirty = true;
        t.compose();
        for y in card.y..card.bottom() {
            for x in card.x..card.right() {
                assert_eq!(t.px(x, y), 0, "card {d}: a seam at {x} {y} ({} {} from the card's far edges)", card.right() - x, card.bottom() - y);
            }
        }
    }
}

#[test]
fn magic_letters_of_an_overlay_show_the_wallpaper_and_not_the_app_behind() {
    // (the action center's headings: a black overlay over an app, with letters cut through it; here a square of a "letter")
    let shown = |app: u32| {
        let mut t = T::new();
        t.client(1, false);
        t.client(3, true);
        t.create(1, 0, Kind::App, 0, 0);
        t.draw(1, 0, &list_fill(SW, SH, app));
        t.s.set_front(Some(1));
        assert_eq!(t.create(3, 0, Kind::Overlay, SW as u32, SH as u32), 0);
        t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
        let mut l = list_fill(SW, SH, 0);
        let square = [(16 * 40, 16 * 40), (16 * 80, 16 * 40), (16 * 80, 16 * 80), (16 * 40, 16 * 80)];
        l.poly(&square, Theme::MAGIC_INK, 255).unwrap();
        t.draw(3, 0, &l);
        t.s.animate(1000);
        t.compose();
        assert_eq!(t.px(20, 20), 0, "the overlay is black round the letter");
        t.px(60, 60)
    };
    assert_eq!(shown(0xFFFFFF), shown(0x000000), "what the app shows does not come through the letter");
}

#[test]
fn the_shell_hears_when_the_app_in_front_has_drawn() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    let shown = |t: &mut T| t.req(3, op::APP_SHOWN, 0, 0, 0, 0)[1];
    t.create(1, 0, Kind::App, 0, 0);
    t.s.set_front(Some(1));
    assert_eq!(shown(&mut t), 0, "a window with nothing in it is not yet shown");
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    let first = shown(&mut t);
    assert_ne!(first, 0);
    assert_eq!(shown(&mut t), first, "nothing new was drawn");
    t.draw(1, 0, &list_fill(SW, SH, 0x222222));
    assert_ne!(shown(&mut t), first);
    t.s.set_front(None);
    assert_eq!(shown(&mut t), 0);
    assert_eq!(t.req(1, op::APP_SHOWN, 0, 0, 0, 0)[0], E_PERM, "the shell's alone");
}

#[test]
fn the_shells_overlay_swings_away_before_the_app_comes_in() {
    let mut t = T::new();
    t.client(1, false);
    t.client(3, true);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0xAA0000));
    assert_eq!(t.create(3, 0, Kind::Overlay, SW as u32, SH as u32), 0);
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(SW as u32, SH as u32));
    t.draw(3, 0, &list_fill(SW, SH, 0x00BB00));
    t.s.animate(1000);
    t.compose();
    let tile = (SW / 4, SH / 4, SW / 2, SH / 4);
    assert_eq!(t.req(1, op::LEAVE_TILE, 0, op::LEAVE_GO, pos_word(0, 0), size_word(10, 10))[0], E_INVAL, "not for an app");
    assert_eq!(t.req(3, op::LEAVE_TILE, 0, op::LEAVE_GO, pos_word(tile.0, tile.1), size_word(tile.2 as u32, tile.3 as u32))[0], 0);
    t.s.set_front(Some(1));
    let mut now = 1000;
    let mut run = |t: &mut T, ms: u64| {
        for _ in 0..ms / 16 {
            now += 16;
            t.s.animate(now);
            t.compose();
        }
    };
    run(&mut t, 600);
    let (x, y) = (tile.0 + tile.2 / 2, tile.1 + tile.3 / 2);
    assert_eq!(t.px(x, y), 0, "the tile has gone from its place");
    assert_eq!(t.px(2, 2), 0x00BB00, "the rest of the overlay stays until the shell takes it away");
    // (the shell takes it away: the app fades in)
    t.req(3, op::SET_RECT, 0, 0, pos_word(0, 0), size_word(0, 0));
    run(&mut t, 600);
    assert_eq!((t.px(2, 2), t.px(x, y)), (0xAA0000, 0xAA0000));
}

// (a sheet slides up from beyond the bottom: with its picture cut to what shows, it had a new size at every step and was drawn whole again each time, 50 ms a step)
#[test]
fn a_sheet_coming_up_from_below_is_moved_without_drawing_again() {
    let mut t = T::new();
    t.client(1, false);
    t.create(1, 0, Kind::App, 0, 0);
    t.draw(1, 0, &list_fill(SW, SH, 0x111111));
    t.s.set_front(Some(1));
    let h = SH / 2;
    assert_eq!(t.req(1, op::CREATE, 1, Kind::Popup as u64, size_word(SW as u32, h as u32), 1)[0], 0);
    let mut l = CommandList::new();
    l.fill(DRect::new(0, 0, SW, h / 2), 0xAA0000).unwrap();
    l.fill(DRect::new(0, h / 2, SW, h / 2), 0x00AA00).unwrap();
    t.draw(1, 1, &l);
    let place = |t: &mut T, y: i32| assert_eq!(t.req(1, op::SET_RECT, 1, 0, pos_word(0, y), size_word(SW as u32, h as u32))[0], 0);
    place(&mut t, SH - h / 4);
    t.compose();
    assert_eq!(t.px(5, SH - 3), 0xAA0000, "its top shows first");
    t.s.take_stats();
    for y in [SH - h / 2, SH - h * 3 / 4, SH - h] {
        place(&mut t, y);
        t.compose();
        assert_eq!((t.px(5, y + 3), t.px(5, y - 3)), (0xAA0000, 0x111111));
    }
    assert_eq!(t.px(5, SH - 3), 0x00AA00);
    assert_eq!(t.s.take_stats().redrawn_px, 0, "moved, not drawn again");
}
