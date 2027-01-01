//! The lock screen against the window service's own core, as the OS side runs it: a transport that calls the service directly, and a stand-in for the session
//! service that accepts one passphrase.
extern crate std;

use super::*;
use alloc::vec;
use metallium_window::proto::{op, ring, split0, word0, E_EXIST, E_INVAL, E_LOGIN, VERSION};
use metallium_window_service::{HeapPages, Pages, WindowService};

const SW: i32 = 1080;
const SH: i32 = 2340;
const PASS: &[u8] = b"throwaway-phone";

struct Host {
    s: WindowService<HeapPages>,
    id: u32,
    tries: u32,
    /// The accounts made (name, passphrase): they log in too.
    made: Vec<(Vec<u8>, Vec<u8>)>,
    /// The account was deleted (`REMOVE_CONFIRM` with the right passphrase).
    removed: bool,
}

impl Transport for Host {
    fn call(&mut self, w: [u64; 3]) -> [u64; 3] {
        let (o, _, arg) = split0(w[0]);
        if o == op::LOCK_VERIFY {
            // (the OS side's `lock_verify`: the session service checks it; accepted, the window service lets go of the lock)
            let n = arg as usize;
            let mut got = vec![0u8; n];
            let read = self.s.pages().get(self.id).map_or(0, |p| ring::scratch_read(p, n, &mut got));
            self.tries += 1;
            if read == n && got == PASS {
                self.s.unlock();
                return [0, 0, 0];
            }
            return [E_LOGIN, if self.tries >= 3 { 2000 } else { 0 }, 0];
        }
        if o == op::REMOVE_CONFIRM {
            // (the OS side's: the session service deletes the account if the passphrase is right; the lock stays)
            let n = arg as usize;
            let mut got = vec![0u8; n];
            let read = self.s.pages().get(self.id).map_or(0, |p| ring::scratch_read(p, n, &mut got));
            if read == n && got == PASS {
                self.removed = true;
                return [0, 0, 0];
            }
            return [E_LOGIN, 0, 0];
        }
        if o == op::LOGIN {
            // (the OS side's login: the session service logs the user in; then nobody is locked out)
            let (nl, pl) = ((arg & 0xFF) as usize, ((arg >> 8) & 0xFF) as usize);
            let mut got = vec![0u8; nl + pl];
            let read = self.s.pages().get(self.id).map_or(0, |p| ring::scratch_read(p, nl + pl, &mut got));
            let known = (&got[..nl] == OWNER.as_bytes() && &got[nl..] == PASS) || self.made.iter().any(|(n, p)| n[..] == got[..nl] && p[..] == got[nl..]);
            if read == nl + pl && known {
                self.s.unlock();
                return [0, 0, 0];
            }
            return [E_LOGIN, 0, 0];
        }
        if o == op::CREATE_USER {
            // (the OS side's `create_user`: "phone" is taken, anyone else is made, with a recovery key of 1..=16)
            let (nl, pl) = ((arg & 0xFF) as usize, ((arg >> 8) & 0xFF) as usize);
            let mut got = vec![0u8; nl + pl];
            let read = self.s.pages().get(self.id).map_or(0, |p| ring::scratch_read(p, nl + pl, &mut got));
            if read != nl + pl {
                return [E_INVAL, 0, 0];
            }
            if &got[..nl] == b"phone" {
                return [E_EXIST, 0, 0];
            }
            self.made.push((got[..nl].to_vec(), got[nl..].to_vec()));
            let key: [u8; 16] = core::array::from_fn(|i| i as u8 + 1);
            return [0, u64::from_le_bytes(key[..8].try_into().unwrap()), u64::from_le_bytes(key[8..].try_into().unwrap())];
        }
        self.s.request(self.id, w)
    }
    fn page(&mut self, _slot: u64) -> Option<&mut [u32]> {
        let id = self.id;
        self.s.pages().get(id)
    }
    fn wait(&mut self, _slot: u64, _word: usize, _value: u32, _ticks: u64) {}
}

/// A window service with an app on the screen and the lock screen started as client `id`.
fn host(id: u32) -> (Host, Lock) {
    let mut s = WindowService::new(SW, SH, HeapPages::default());
    assert!(s.connect(1, false));
    assert_eq!(s.request(1, [word0(op::HELLO, 0, VERSION as u64), 0, 0])[0], 0);
    assert_eq!(s.request(1, [word0(op::CREATE, 0, Kind::App as u64), 0, 0])[0], 0);
    assert!(s.connect(id, false));
    s.set_lockscreen(id, true);
    let mut h = Host { s, id, tries: 0, made: Vec::new(), removed: false };
    let l = Lock::start(&mut h).expect("the lock screen starts");
    (h, l)
}

/// The cover lifted off by a finger, all the way.
fn uncover(h: &mut Host, l: &mut Lock) {
    assert!(l.cover.up, "the cover is up");
    let (w, hh) = l.size;
    h.s.pointer(1, Phase::Down, w / 2, hh * 3 / 4);
    h.s.pointer(1, Phase::Move, w / 2, hh / 4);
    h.s.pointer(1, Phase::Up, w / 2, hh / 4);
    l.step(h, 0);
    l.step(h, 10_000);
    assert!(!l.cover.up, "the cover is gone");
}

/// The screen as the window service draws it now.
fn screen(h: &mut Host, (w, hh): (i32, i32)) -> Vec<u32> {
    let mut buf = vec![0u32; (w * hh) as usize];
    // (drawn from nothing each time: the pictures the service had were another scene's)
    let mut soft = metallium_window_service::SoftScene::default();
    h.s.scene_lost();
    assert!(h.s.compose_scene(&mut metallium_window_service::SoftFrame { soft: &mut soft, buf: &mut buf, stride: w as usize, size: (w, hh) }), "the scene was refused");
    buf.iter().map(|p| p & 0xFF_FFFF).collect()
}

fn type_str(h: &mut Host, l: &mut Lock, s: &[u8], now: u64) {
    for &c in s {
        let (code, mods) = keymap::key_of(c as char).unwrap();
        h.s.key(code, true, mods);
        h.s.key(code, false, mods);
        l.step(h, now);
    }
    h.s.key(keymap::ENTER, true, 0);
    l.step(h, now);
}

#[test]
fn the_power_key_locks_and_only_the_passphrase_unlocks() {
    let (mut h, mut l) = host(9);
    l.step(&mut h, 0);
    assert!(!l.is_locked() && !h.s.is_locked(), "it starts unlocked (the user has just logged in)");
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 1000);
    assert!(l.is_locked() && h.s.is_locked());
    // a wrong one: still locked, and said so
    type_str(&mut h, &mut l, b"wrong", 2000);
    assert!(l.is_locked() && h.s.is_locked());
    assert!(l.note.starts_with("Wrong passphrase"));
    assert!(l.text.is_empty(), "what was typed is gone");
    // the right one
    type_str(&mut h, &mut l, PASS, 3000);
    assert!(!l.is_locked() && !h.s.is_locked());
}

#[test]
fn the_button_under_the_field_does_what_enter_does() {
    let (mut h, mut l) = host(9);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    uncover(&mut h, &mut l);
    let b = l.go_rect().expect("the button shows over the keyboard");
    let (_, field) = l.fields();
    assert!(b.y >= field.bottom() && b.bottom() <= l.kb_rect().y && (b.x, b.w) == (field.x, field.w));
    let tap = |h: &mut Host, l: &mut Lock, now: u64| {
        h.s.pointer(1, Phase::Down, b.x + b.w / 2, b.y + b.h / 2);
        l.step(h, now);
        assert!(l.go_down);
        h.s.pointer(1, Phase::Up, b.x + b.w / 2, b.y + b.h / 2);
        l.step(h, now);
        assert!(!l.go_down);
    };
    for &c in b"wrong" {
        l.push(c);
    }
    tap(&mut h, &mut l, 10);
    assert!(l.is_locked() && l.note.starts_with("Wrong passphrase"));
    for &c in PASS {
        l.push(c);
    }
    // (a finger that slides off the button before it lifts does nothing)
    h.s.pointer(1, Phase::Down, b.x + b.w / 2, b.y + b.h / 2);
    h.s.pointer(1, Phase::Up, b.x + b.w / 2, b.y - 300);
    l.step(&mut h, 20);
    assert!(l.is_locked() && !l.go_down);
    tap(&mut h, &mut l, 30);
    assert!(!l.is_locked() && !h.s.is_locked());
}

#[test]
fn delete_account_asks_for_the_passphrase_and_can_be_cancelled() {
    let (mut h, mut l) = host(9);
    l.step(&mut h, 0);
    assert!(l.ask_remove(&mut h, 0, None) && l.is_locked() && h.s.is_locked(), "the screen covers everything");
    assert_eq!((l.title().as_str(), l.go_label()), ("Delete account", "Delete account"));
    let (go, cancel) = (l.go_rect().unwrap(), l.cancel_rect().unwrap());
    assert!(go.intersect(&cancel).is_empty() && go.y == cancel.y && cancel.x < go.x);
    let tap = |h: &mut Host, l: &mut Lock, r: Rect, now: u64| {
        h.s.pointer(1, Phase::Down, r.x + r.w / 2, r.y + r.h / 2);
        h.s.pointer(1, Phase::Up, r.x + r.w / 2, r.y + r.h / 2);
        l.step(h, now);
    };
    // a wrong passphrase deletes nothing
    for &c in b"wrong" {
        l.push(c);
    }
    tap(&mut h, &mut l, go, 10);
    assert!(!h.removed && l.note.starts_with("Wrong passphrase") && l.is_locked());
    // Cancel: the caller takes the lock off, and the user is back, with nothing typed left
    l.push(b'x');
    tap(&mut h, &mut l, cancel, 20);
    assert!(l.take_remove_cancel() && !l.take_remove_cancel() && l.text.is_empty());
    h.s.unlock();
    l.end_remove(&mut h);
    assert!(!l.is_locked() && !h.s.is_locked() && !h.removed);
    // asked again; the power key makes it the plain lock screen, whose passphrase only unlocks
    assert!(l.ask_remove(&mut h, 30, None));
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 40);
    assert!(l.is_locked() && l.cancel_rect().is_none() && l.go_label() == "Unlock");
    type_str(&mut h, &mut l, PASS, 50);
    assert!(!l.is_locked() && !h.removed);
    // asked again, the right passphrase: deleted, and the screen says so and takes nothing more
    assert!(l.ask_remove(&mut h, 60, None));
    type_str(&mut h, &mut l, PASS, 70);
    assert!(h.removed && l.is_locked() && l.title() == "Account deleted" && l.go_rect().is_none() && l.cancel_rect().is_none());
    // not from a login screen
    let mut s = WindowService::new(SW, SH, HeapPages::default());
    assert!(s.connect(9, false));
    s.set_lockscreen(9, true);
    let mut h = Host { s, id: 9, tries: 0, made: Vec::new(), removed: false };
    let mut l = Lock::start_login(&mut h, 0).unwrap();
    assert!(!l.ask_remove(&mut h, 0, None));
}

#[test]
fn a_lock_screen_started_again_while_locked_locks_at_once() {
    let (mut h, mut l) = host(9);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    assert!(h.s.is_locked());
    // it goes (the service lost its client: as after a crash)
    drop(l);
    h.s.disconnect(9);
    assert!(h.s.is_locked(), "the lock is the service's");
    // it comes back as a new client: told the session is locked, it locks
    assert!(h.s.connect(10, false));
    h.s.set_lockscreen(10, true);
    h.id = 10;
    let mut l = Lock::start(&mut h).unwrap();
    l.step(&mut h, 100);
    assert!(l.is_locked());
    type_str(&mut h, &mut l, PASS, 200);
    assert!(!h.s.is_locked());
}

#[test]
fn the_keys_on_the_screen_type_and_shift_makes_one_capital() {
    let (mut h, mut l) = host(9);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    uncover(&mut h, &mut l);
    let tap = |h: &mut Host, l: &mut Lock, want: Key| {
        let (r, _) = l.keys().into_iter().find(|k| k.1 == want).unwrap();
        let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
        h.s.pointer(1, Phase::Down, x, y);
        h.s.pointer(1, Phase::Up, x, y);
        l.step(h, 10);
    };
    tap(&mut h, &mut l, Key::Shift);
    tap(&mut h, &mut l, Key::Char('h'));
    tap(&mut h, &mut l, Key::Char('i'));
    tap(&mut h, &mut l, Key::Symbols(true));
    tap(&mut h, &mut l, Key::Char('-'));
    assert_eq!(l.text, b"Hi-");
    tap(&mut h, &mut l, Key::Backspace);
    assert_eq!(l.text, b"Hi");
}

#[test]
fn the_login_screen_takes_the_owners_passphrase_then_becomes_the_lock_screen() {
    let (mut h, _) = host(9);
    // (a second lock client stands for the window service's at boot: the first was only made by `host`)
    h.s.disconnect(9);
    h.s.unlock();
    assert!(h.s.connect(11, false));
    h.s.set_lockscreen(11, true);
    h.id = 11;
    let mut l = Lock::start_login(&mut h, 0).unwrap();
    assert!(l.is_locked() && h.s.is_locked(), "nothing but the login screen until somebody logs in");
    assert!(l.fields().0.is_none() && l.login.as_ref().unwrap().name == OWNER.as_bytes(), "no name is asked for: the phone has one owner");
    // nothing typed, then a wrong passphrase
    type_str(&mut h, &mut l, b"", 10);
    assert!(!l.logged_in() && h.s.is_locked());
    type_str(&mut h, &mut l, b"nope", 20);
    assert!(!l.logged_in() && h.s.is_locked());
    assert!(l.note.starts_with("Wrong"));
    assert!(l.text.is_empty(), "what was typed is gone");
    // the right one
    type_str(&mut h, &mut l, PASS, 60);
    assert!(l.logged_in() && !h.s.is_locked(), "logged in");
    assert!(l.text.is_empty(), "the passphrase is not kept");
    assert!(l.is_locked(), "the welcome stays until the desktop is there");
    l.desktop_ready(&mut h);
    assert!(!l.is_locked() && !l.logged_in());
    // from now on it is the lock screen
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 100);
    assert!(l.is_locked() && l.login.is_none());
    type_str(&mut h, &mut l, PASS, 200);
    assert!(!h.s.is_locked());
}

#[test]
fn the_lock_screen_has_no_switch_user_button() {
    let (mut h, mut l) = host(9);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    assert!(l.switch_rect().is_none());
    // (the caller may still say there is somebody to switch to)
    l.set_switch(true);
    l.step(&mut h, 10);
    assert!(l.switch_rect().is_none() && !l.take_switch());
    assert!(l.is_locked() && h.s.is_locked());
}

#[test]
fn add_user_takes_a_name_and_the_passphrase_twice_then_shows_the_recovery_key_once() {
    let (mut h, mut l) = host(9);
    l.step(&mut h, 0);
    l.open_add_user(&mut h);
    assert!(l.adding_user());
    // (it has arrived)
    for now in [0, 1, 500] {
        l.step(&mut h, now);
    }
    let tap = |h: &mut Host, l: &mut Lock, x: i32, y: i32| {
        h.s.pointer(1, Phase::Down, x, y);
        h.s.pointer(1, Phase::Up, x, y);
        l.step(h, 500);
    };
    let tap_key = |h: &mut Host, l: &mut Lock, want: Key| {
        let (r, _) = l.keys().into_iter().find(|k| k.1 == want).unwrap();
        tap(h, l, r.x + r.w / 2, r.y + r.h / 2);
    };
    let type_in = |h: &mut Host, l: &mut Lock, s: &str| {
        for c in s.chars() {
            tap_key(h, l, Key::Char(c));
        }
        tap_key(h, l, Key::Enter);
    };
    // (the form has the touches: every key below is a tap on it, over the app)
    // a name that is taken, then the passphrases that differ
    type_in(&mut h, &mut l, "phone");
    type_in(&mut h, &mut l, "abc");
    type_in(&mut h, &mut l, "abd");
    assert_eq!(l.adding.as_ref().unwrap().note, "The passphrases differ");
    let a = l.adding.as_mut().unwrap();
    a.field = 2;
    a.again.clear();
    type_in(&mut h, &mut l, "abc");
    assert_eq!(l.adding.as_ref().unwrap().note, "That name is taken");
    // another name: made, and the key shown in groups of four
    let a = l.adding.as_mut().unwrap();
    a.name = b"guest".to_vec();
    a.field = 2;
    let (_, add) = l.form_buttons();
    tap(&mut h, &mut l, add.x + 10, add.y + 10);
    let a = l.adding.as_ref().unwrap();
    let (name, key) = a.made.clone().expect("made");
    assert_eq!(name, "guest");
    assert_eq!(key.len(), 26 + 6);
    assert!(a.pass.is_empty() && a.again.is_empty(), "the passphrases are gone");
    // Done: the form goes
    let (_, done) = l.form_buttons();
    tap(&mut h, &mut l, done.x + 10, done.y + 10);
    assert!(!l.adding_user());
}

#[test]
fn locking_closes_the_add_user_form_and_forgets_what_was_typed() {
    let (mut h, mut l) = host(9);
    l.open_add_user(&mut h);
    l.adding.as_mut().unwrap().pass = b"secret".to_vec();
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 10);
    assert!(l.is_locked() && !l.adding_user());
}

#[test]
fn the_setup_screen_makes_the_owner_from_the_passphrase_twice_and_logs_them_in() {
    let (mut h, _) = host(9);
    h.s.disconnect(9);
    assert!(h.s.connect(9, false));
    h.s.set_lockscreen(9, true);
    let mut l = Lock::start_setup(&mut h, 0).expect("the setup screen starts");
    l.step(&mut h, 0);
    assert!(l.is_locked() && h.s.is_locked(), "it covers the screen");
    assert!(l.fields().0.is_none() && l.again_field().is_some(), "no name; the passphrase is asked for twice");
    // passphrases that differ: said so, and both typed again
    type_str(&mut h, &mut l, b"one passphrase", 1000);
    type_str(&mut h, &mut l, b"another", 1000);
    assert_eq!(l.note, "The passphrases differ");
    assert!(h.made.is_empty() && l.text.is_empty() && l.login.as_ref().unwrap().again.is_empty(), "nothing made; what was typed is gone");
    assert!(!l.logged_in() && h.s.is_locked());
    // the same twice: made, and logged in
    type_str(&mut h, &mut l, b"one passphrase", 2000);
    type_str(&mut h, &mut l, b"one passphrase", 2000);
    assert_eq!(h.made, vec![(OWNER.as_bytes().to_vec(), b"one passphrase".to_vec())]);
    assert!(l.logged_in() && !h.s.is_locked(), "logged in");
    assert!(l.text.is_empty() && l.login.as_ref().unwrap().again.is_empty(), "nothing typed is kept");
    assert!(l.again_field().is_none());
}

#[test]
fn the_setup_screen_makes_no_account_without_a_passphrase() {
    let (mut h, _) = host(9);
    h.s.disconnect(9);
    assert!(h.s.connect(9, false));
    h.s.set_lockscreen(9, true);
    let mut l = Lock::start_setup(&mut h, 0).unwrap();
    for now in [1000, 1100, 1200] {
        type_str(&mut h, &mut l, b"", now);
    }
    // the first field filled, the second left empty
    type_str(&mut h, &mut l, b"pass", 2000);
    type_str(&mut h, &mut l, b"", 2100);
    assert!(h.made.is_empty() && !l.logged_in() && h.s.is_locked());
}

#[test]
fn the_storage_lock_takes_the_volumes_passphrase_through_the_lock_check() {
    let (mut h, _) = host(9);
    h.s.disconnect(9);
    assert!(h.s.connect(9, false));
    h.s.set_lockscreen(9, true);
    let mut l = Lock::start_volume(&mut h, 0).expect("the storage's lock starts");
    l.step(&mut h, 0);
    assert!(l.is_locked() && h.s.is_locked() && l.login.is_none(), "a passphrase only, no name");
    type_str(&mut h, &mut l, b"wrong", 1000);
    assert!(l.is_locked() && l.note.starts_with("Wrong passphrase"));
    type_str(&mut h, &mut l, PASS, 2000);
    assert!(!l.is_locked() && !h.s.is_locked(), "open");
    assert!(l.text.is_empty());
}

#[test]
fn the_fields_lie_between_the_header_and_the_keyboard_on_a_phone_and_on_a_short_wide_screen() {
    for (w, h) in [(SW, SH), (1024, 768), (1280, 720)] {
        for mode in 0..3 {
            let mut s = WindowService::new(w, h, HeapPages::default());
            assert!(s.connect(9, false));
            s.set_lockscreen(9, true);
            let mut host = Host { s, id: 9, tries: 0, made: Vec::new(), removed: false };
            let l = match mode {
                0 => Lock::start_volume(&mut host, 0),
                1 => Lock::start_login(&mut host, 0),
                _ => Lock::start_setup(&mut host, 0),
            }
            .unwrap();
            let (_, title_y, top) = l.header();
            let (name, pass) = l.fields();
            let all: Vec<Rect> = name.into_iter().chain([pass]).chain(l.again_field()).collect();
            let k = l.kb_rect();
            for (i, r) in all.iter().enumerate() {
                assert!(r.y >= top && r.bottom() <= k.y, "{w}x{h} mode {mode}: field {i} {r:?} between the header ({top}) and the keys ({})", k.y);
                for q in &all[i + 1..] {
                    assert!(r.intersect(q).is_empty(), "{w}x{h} mode {mode}: fields apart");
                }
            }
            assert!(title_y >= 0);
        }
    }
}

#[test]
fn a_notice_says_its_piece_and_takes_no_input() {
    let (mut h, _) = host(9);
    h.s.disconnect(9);
    assert!(h.s.connect(9, false));
    h.s.set_lockscreen(9, true);
    let mut l = Lock::start_notice(&mut h, 0, "Storage damaged", "This phone's storage cannot be read").unwrap();
    l.step(&mut h, 0);
    assert!(l.is_locked() && h.s.is_locked(), "it covers the screen and stays");
    type_str(&mut h, &mut l, PASS, 1000);
    let k = l.kb_rect();
    h.s.pointer(0, Phase::Down, k.x + k.w / 2, k.y + k.h / 2);
    h.s.pointer(0, Phase::Up, k.x + k.w / 2, k.y + k.h / 2);
    l.step(&mut h, 2000);
    assert!(l.text.is_empty() && l.is_locked() && h.s.is_locked() && h.tries == 0, "nothing typed, nothing checked");
}

#[test]
fn the_welcome_after_a_login_feels_no_keys() {
    let (mut h, _) = host(9);
    h.s.disconnect(9);
    h.s.unlock();
    assert!(h.s.connect(11, false));
    h.s.set_lockscreen(11, true);
    h.id = 11;
    let mut l = Lock::start_login(&mut h, 0).unwrap();
    uncover(&mut h, &mut l);
    h.made.push((OWNER.as_bytes().to_vec(), PASS.to_vec()));
    let (r, _) = l.keys().into_iter().find(|k| k.1 == Key::Char('g')).unwrap();
    let tap = |h: &mut Host, l: &mut Lock| {
        h.s.pointer(1, Phase::Down, r.x + r.w / 2, r.y + r.h / 2);
        h.s.pointer(1, Phase::Up, r.x + r.w / 2, r.y + r.h / 2);
        l.step(h, 20);
    };
    tap(&mut h, &mut l);
    assert!(h.s.take_vibrate().is_some(), "a key buzzes while there is a keyboard");
    h.s.key(keymap::BACKSPACE, true, 0);
    type_str(&mut h, &mut l, PASS, 30);
    assert!(l.logged_in(), "the welcome shows");
    tap(&mut h, &mut l);
    assert!(h.s.take_vibrate().is_none() && l.pad.idle());
}

/// Pictures of the screens, to look at while designing (not a check): `PREVIEW=/some/dir cargo test -p metallium-lock preview -- --ignored`.
#[test]
fn back_home_and_recents_close_the_add_form_and_its_keys_stay_above_the_navigation_bar() {
    let mut s = WindowService::new(SW, SH, HeapPages::default());
    assert!(s.connect(9, false) && s.connect(5, true));
    s.set_lockscreen(9, true);
    s.set_shell(5, true);
    assert_eq!(s.request(5, [word0(op::HELLO, 0, VERSION as u64), 0, 0])[0], 0);
    assert_eq!(s.request(5, [word0(op::SET_INSETS, 0, 0), metallium_window::proto::size_word(80, 132), 0])[0], 0);
    let mut h = Host { s, id: 9, tries: 0, made: Vec::new(), removed: false };
    let mut l = Lock::start(&mut h).unwrap();
    l.show_wallpaper(&mut h).unwrap();
    assert!(l.dirty, "the screen is drawn again once it has the wallpaper");
    for leave in 0..2 {
        l.open_add_user(&mut h);
        l.step(&mut h, 0);
        assert!(l.adding_user());
        assert!(l.kb_rect().bottom() <= SH - l.bars.1, "keys above the bar: {:?} {:?}", l.kb_rect(), l.bars);
        assert!(l.bars.1 > 0 && l.form_fields()[0].y > l.bars.0);
        match leave {
            0 => assert_eq!(h.s.request(5, [word0(op::BACK, 0, 0), 0, 0])[0], 0),
            _ => h.s.set_front(Some(77)),
        }
        l.step(&mut h, 10);
        assert!(!l.adding_user(), "way {leave} closes it");
        // it goes over a moment, not at once, and is then gone
        assert!(l.adding.is_some() && l.form_going());
        l.step(&mut h, 100);
        l.step(&mut h, 300);
        assert!(l.adding.is_some());
        l.step(&mut h, 500);
        assert!(l.adding.is_none() && l.form_move.is_none(), "way {leave} takes it down");
    }
}

fn two_accounts() -> std::vec::Vec<User> {
    [(1, "computer", true, false), (2, "sam", false, true)]
        .map(|(uid, name, admin, child)| User { uid, name: name.into(), admin, child, logged_in: false, you: false })
        .to_vec()
}

#[test]
fn the_login_screen_offers_the_accounts_when_there_is_more_than_one() {
    let mut s = WindowService::new(SW, SH, HeapPages::default());
    assert!(s.connect(9, false));
    s.set_lockscreen(9, true);
    let mut h = Host { s, id: 9, tries: 0, made: Vec::new(), removed: false };
    let mut l = Lock::start_login(&mut h, 0).unwrap();
    uncover(&mut h, &mut l);
    let tap = |h: &mut Host, l: &mut Lock, r: Rect| {
        h.s.pointer(1, Phase::Down, r.x + r.w / 2, r.y + r.h / 2);
        l.step(h, 10);
        h.s.pointer(1, Phase::Up, r.x + r.w / 2, r.y + r.h / 2);
        l.step(h, 20);
    };
    // one account: nothing to choose, the button is as wide as the field
    let (alone, whole) = (l.fields().1, l.go_rect().unwrap());
    assert!(l.other_rect().is_none() && whole.w == alone.w);
    l.accounts = two_accounts();
    l.login.as_mut().unwrap().name = b"computer".to_vec();
    // two: Switch account beside the button, which still fits over the keyboard; the passphrase is where it was
    let (other, go) = (l.other_rect().expect("Switch account shows"), l.go_rect().expect("the button still fits over the keyboard"));
    assert!(other.right() < go.x && other.y == go.y && go.right() == whole.right() && l.fields().1 == alone);
    assert_eq!((l.choices(), l.title().as_str()), (0, "Administrator"));
    // typed, then Switch account: the list of accounts, what was typed gone, no keys
    h.s.key(keymap::key_of('x').unwrap().0, true, 0);
    l.step(&mut h, 5);
    assert_eq!(l.text.len(), 1);
    tap(&mut h, &mut l, other);
    assert!(l.choosing() && l.text.is_empty() && !l.keys_shown() && l.go_rect().is_none());
    assert_eq!((l.choices(), l.title().as_str(), l.subtitle().as_deref()), (2, "Sign in", Some("Choose an account")));
    assert!(l.choice_rect(0).bottom() <= l.choice_rect(1).y && l.choice_rect(0).y >= l.plan().top);
    // (nothing is typed there)
    h.s.key(keymap::key_of('x').unwrap().0, true, 0);
    l.step(&mut h, 25);
    assert!(l.text.is_empty());
    // a finger that slides off a row chooses nothing
    let (r0, r1) = (l.choice_rect(0), l.choice_rect(1));
    h.s.pointer(1, Phase::Down, r1.x + 40, r1.y + 10);
    l.step(&mut h, 30);
    assert_eq!(l.choice_down, Some(1));
    h.s.pointer(1, Phase::Up, r0.x + 40, r0.y + 10);
    l.step(&mut h, 31);
    assert!(l.choosing() && l.choice_down.is_none());
    // the second row: that account's passphrase is asked for
    tap(&mut h, &mut l, r1);
    assert!(!l.choosing() && l.keys_shown());
    assert_eq!((l.login.as_ref().unwrap().name.as_slice(), l.title().as_str()), (&b"sam"[..], "Sam"));
    h.made.push((b"sam".to_vec(), PASS.to_vec()));
    type_str(&mut h, &mut l, PASS, 40);
    assert!(l.logged_in());
}

#[test]
fn the_cover_lies_over_the_page_and_follows_the_finger_off_the_top() {
    let (mut h, mut l) = host(9);
    l.set_status(Some((14, 32)), None, false);
    l.set_date(Some(1_798_900_330));
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    assert!(l.is_locked() && l.cover.up && l.cover.lift == 0);
    // the time in large figures and the date are on it
    let list = l.cover_picture();
    assert!(list.commands().iter().filter(|c| matches!(c, metallium_draw::Cmd::Poly { .. })).count() >= 5, "the time's figures");
    assert!(list.commands().iter().any(|c| matches!(c, metallium_draw::Cmd::Label { .. })), "the date");
    // the page's black is under it: the wallpaper shows all over, at a place where the page has nothing
    let at = |px: &[u32], y: i32| px[(y * SW + 4) as usize];
    let px = screen(&mut h, (SW, SH));
    assert!(at(&px, SH / 2) != 0 && at(&px, SH - 300) != 0 && at(&px, 200) != 0, "the cover hides the page");
    // a finger lifts it: what it leaves at the bottom is the page, the rest still the cover
    h.s.pointer(1, Phase::Down, 500, 2000);
    h.s.pointer(1, Phase::Move, 500, 1600);
    l.step(&mut h, 100);
    assert_eq!(l.cover.lift, 400);
    let px = screen(&mut h, (SW, SH));
    assert!(at(&px, SH - 200) == 0 && at(&px, SH - 600) != 0, "the page shows under the lifted cover");
    // (nothing reaches the page meanwhile: its keys are not felt)
    assert!(l.pad.idle() && l.text.is_empty());
    // let go that low, it falls back
    h.s.pointer(1, Phase::Up, 500, 1600);
    l.step(&mut h, 1000);
    assert!(l.cover.up && l.cover.glide.is_some());
    l.step(&mut h, 1100);
    assert!(l.cover.lift > 0 && l.cover.lift < 400, "on its way down: {}", l.cover.lift);
    l.step(&mut h, 2000);
    assert!(l.cover.up && l.cover.lift == 0 && l.cover.glide.is_none());
    // a tap lifts it a little and it comes down again
    h.s.pointer(1, Phase::Down, 500, 1000);
    h.s.pointer(1, Phase::Up, 500, 1000);
    l.step(&mut h, 3000);
    l.step(&mut h, 3000 + COVER_MS);
    assert_eq!(l.cover.lift, SH / COVER_HOP);
    l.step(&mut h, 3001 + COVER_MS);
    l.step(&mut h, 3001 + 2 * COVER_MS);
    assert!(l.cover.up && l.cover.lift == 0 && l.cover.glide.is_none());
    // a short quick flick up sends it off
    h.s.pointer(1, Phase::Down, 500, 2000);
    l.step(&mut h, 4000);
    h.s.pointer(1, Phase::Move, 500, 1900);
    l.step(&mut h, 4050);
    h.s.pointer(1, Phase::Up, 500, 1800);
    l.step(&mut h, 4100);
    assert!(l.cover.glide.as_ref().is_some_and(|g| g.to == SH));
    l.step(&mut h, 5000);
    assert!(!l.cover.up && l.is_locked(), "gone: the page asks for the passphrase");
    let px = screen(&mut h, (SW, SH));
    assert!(at(&px, 300) == 0 && at(&px, SH / 2) == 0, "the page alone");
    // and the page takes the touches now
    let b = l.go_rect().unwrap();
    h.s.pointer(1, Phase::Down, b.x + 10, b.y + 10);
    l.step(&mut h, 5010);
    assert!(l.go_down);
    h.s.pointer(1, Phase::Cancel, 0, 0);
    l.step(&mut h, 5020);
}

#[test]
fn the_cover_is_back_when_the_display_goes_off_behind_the_lock() {
    let (mut h, mut l) = host(9);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    // a key of a keyboard sends the cover off, and is typed
    h.s.key(keymap::key_of('a').unwrap().0, true, 0);
    l.step(&mut h, 10);
    assert!(l.cover.glide.is_some() && l.text == b"a");
    l.step(&mut h, 1000);
    assert!(!l.cover.up);
    // the power key: the display goes off; what was typed is gone and the cover is up again
    h.s.key(KEY_POWER, true, 0);
    l.step(&mut h, 2000);
    assert!(l.is_locked() && l.cover.up && l.cover.lift == 0 && l.text.is_empty());
    h.s.key(KEY_POWER, true, 0);
    l.step(&mut h, 3000);
    assert!(l.cover.up, "still there when the display comes on");
    // only the passphrase unlocks, and the cover goes with the lock
    type_str(&mut h, &mut l, PASS, 4000);
    assert!(!l.is_locked() && !h.s.is_locked() && !l.cover.up);
}

#[test]
fn the_cover_is_back_when_the_display_goes_off_by_itself() {
    let (mut h, mut l) = host(9);
    h.s.animate(1000);
    h.s.set_screen_timeout(60);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    uncover(&mut h, &mut l);
    h.s.animate(30_000);
    l.step(&mut h, 30_000);
    assert!(l.is_locked() && !l.cover.up, "left alone for half the time: still the page");
    h.s.animate(62_000);
    l.step(&mut h, 62_000);
    assert!(h.s.screen_is_off(), "the display went off");
    assert!(l.is_locked() && l.cover.up && l.cover.lift == 0);
}

#[test]
fn the_screens_that_ask_for_something_else_have_no_cover() {
    let fresh = || {
        let mut s = WindowService::new(SW, SH, HeapPages::default());
        assert!(s.connect(9, false));
        s.set_lockscreen(9, true);
        Host { s, id: 9, tries: 0, made: Vec::new(), removed: false }
    };
    let mut h = fresh();
    assert!(!Lock::start_setup(&mut h, 0).unwrap().cover.up);
    let mut h = fresh();
    assert!(!Lock::start_volume(&mut h, 0).unwrap().cover.up);
    let mut h = fresh();
    assert!(!Lock::start_notice(&mut h, 0, "A", "b").unwrap().cover.up);
    let mut h = fresh();
    assert!(Lock::start_login(&mut h, 0).unwrap().cover.up);
    let mut h = fresh();
    let mut l = Lock::start(&mut h).unwrap();
    assert!(l.ask_remove(&mut h, 0, None) && !l.cover.up);
    // (the power key there: it is the lock screen from then on, under its cover)
    h.s.key(KEY_POWER, true, 0);
    l.step(&mut h, 10);
    assert!(l.is_locked() && !l.remove && l.cover.up);
}

#[test]
#[ignore]
fn preview() {
    let Ok(dir) = std::env::var("PREVIEW") else { return };
    let save_list = |name: &str, list: metallium_draw::CommandList, (w, hh): (i32, i32)| {
        let mut buf = vec![0u32; (w * hh) as usize];
        let mut c = metallium_gfx::Canvas::new(&mut buf, w, hh, w);
        metallium_draw_soft::render(&list, &metallium_draw::NoImages, &mut c);
        let mut out = std::format!("P6 {w} {hh} 255\n").into_bytes();
        for p in &buf {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        std::fs::write(std::format!("{dir}/{name}.ppm"), out).unwrap();
    };
    let save = |name: &str, h: &mut Host, l: &mut Lock, (w, hh): (i32, i32)| {
        let list = l.picture(h, 0);
        save_list(name, list, (w, hh));
    };
    for (tag, size) in [("", (SW, SH)), ("-wide", (1280, 720))] {
        let fresh = |size: (i32, i32)| {
            let mut s = WindowService::new(size.0, size.1, HeapPages::default());
            assert!(s.connect(9, false));
            s.set_lockscreen(9, true);
            Host { s, id: 9, tries: 0, made: Vec::new(), removed: false }
        };
        // the lock screen: its cover as the window service shows it, at rest and half lifted
        let save_screen = |name: &str, h: &mut Host| {
            let px = screen(h, size);
            let mut out = std::format!("P6 {} {} 255\n", size.0, size.1).into_bytes();
            for p in &px {
                out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
            }
            std::fs::write(std::format!("{dir}/{name}.ppm"), out).unwrap();
        };
        let mut h = fresh(size);
        let mut l = Lock::start(&mut h).unwrap();
        l.set_status(Some((14, 32)), None, true);
        l.set_date(Some(1_798_900_330));
        l.lock_now(&mut h, 0);
        save_screen(&std::format!("cover{tag}"), &mut h);
        h.s.pointer(1, Phase::Down, size.0 / 2, size.1 * 9 / 10);
        h.s.pointer(1, Phase::Move, size.0 / 2, size.1 / 2);
        l.step(&mut h, 5);
        save_screen(&std::format!("cover-lifted{tag}"), &mut h);
        h.s.pointer(1, Phase::Cancel, 0, 0);
        l.step(&mut h, 6);
        // the lock screen: empty, typed in, a wrong passphrase
        let mut h = fresh(size);
        let mut l = Lock::start(&mut h).unwrap();
        l.lock_now(&mut h, 0);
        save(&std::format!("lock{tag}"), &mut h, &mut l, size);
        for &c in b"secret" {
            let (code, mods) = keymap::key_of(c as char).unwrap();
            h.s.key(code, true, mods);
            l.step(&mut h, 10);
        }
        save(&std::format!("lock-typed{tag}"), &mut h, &mut l, size);
        type_str(&mut h, &mut l, b"", 20);
        save(&std::format!("lock-wrong{tag}"), &mut h, &mut l, size);
        // the login screen, and the welcome after it
        let mut h = fresh(size);
        let mut l = Lock::start_login(&mut h, 0).unwrap();
        save(&std::format!("login{tag}"), &mut h, &mut l, size);
        h.made.push((OWNER.as_bytes().to_vec(), PASS.to_vec()));
        type_str(&mut h, &mut l, PASS, 30);
        save(&std::format!("welcome{tag}"), &mut h, &mut l, size);
        // two accounts to choose from, and the form that adds a child's
        let mut h = fresh(size);
        let mut l = Lock::start_login(&mut h, 0).unwrap();
        l.accounts = two_accounts();
        l.login.as_mut().unwrap().name = l.accounts[0].name.as_bytes().to_vec();
        save(&std::format!("several{tag}"), &mut h, &mut l, size);
        l.login.as_mut().unwrap().choosing = true;
        save(&std::format!("choose{tag}"), &mut h, &mut l, size);
        let mut h = fresh(size);
        let mut l = Lock::start(&mut h).unwrap();
        l.open_add_user(&mut h);
        for &c in b"sam" {
            l.form_key(&mut h, Key::Char(c as char));
        }
        // (the form is another window's picture: what the service was given for it)
        let list = l.form_picture(&[]).0;
        save_list(&std::format!("child{tag}"), list, size);
        // setting up, the storage's passphrase, a notice
        let mut h = fresh(size);
        let mut l = Lock::start_setup(&mut h, 0).unwrap();
        save(&std::format!("setup{tag}"), &mut h, &mut l, size);
        let mut h = fresh(size);
        let mut l = Lock::start_volume(&mut h, 0).unwrap();
        save(&std::format!("volume{tag}"), &mut h, &mut l, size);
        // Delete account, and after it
        let mut h = fresh(size);
        let mut l = Lock::start(&mut h).unwrap();
        l.ask_remove(&mut h, 0, None);
        save(&std::format!("remove{tag}"), &mut h, &mut l, size);
        type_str(&mut h, &mut l, PASS, 10);
        save(&std::format!("removed{tag}"), &mut h, &mut l, size);
        let mut h = fresh(size);
        let mut l = Lock::start_notice(&mut h, 0, "Storage damaged", "This phone's storage cannot be read.\nIt was not changed.").unwrap();
        save(&std::format!("notice{tag}"), &mut h, &mut l, size);
    }
}

#[test]
fn the_navigation_bars_arrowhead_puts_the_keyboard_away_and_a_field_brings_it_back() {
    let (mut h, mut l) = host(9);
    h.s.key(KEY_POWER, true, 0);
    h.s.wake();
    l.step(&mut h, 0);
    uncover(&mut h, &mut l);
    assert!(l.go_rect().is_some() && l.kb_rect().bottom() <= SH - metallium_window::bars::nav_h(SH));
    let tap = |h: &mut Host, l: &mut Lock, r: Rect| {
        h.s.pointer(1, Phase::Down, r.x + r.w / 2, r.y + r.h / 2);
        l.step(h, 10);
        h.s.pointer(1, Phase::Up, r.x + r.w / 2, r.y + r.h / 2);
        l.step(h, 20);
    };
    let down = l.down_rect();
    tap(&mut h, &mut l, down);
    assert!(l.kb_hidden && l.is_locked());
    let (_, field) = l.fields();
    tap(&mut h, &mut l, field);
    assert!(!l.kb_hidden);
}
