//! The on-screen keyboard's keys (`metallium_window::keyboard`): where they are, which one a finger is on, what each one sends, and how they look. The window and when it
//! shows are SystemUI's; the keys go to the app typing as hardware keys do (`op::TYPE`, [`crate::ui::keymap`]).
//!
//! Three layers: letters (shift for one capital), symbols, and more symbols: between them every printable ASCII character, so any passphrase can be typed. The keys are
//! flat (Windows Phone 8.1's): dark grey squares on a near-black ground, white letters (lowercase unless shifted), the pressed key and an active shift in the accent.
//!
//! It is the system's one keyboard. SystemUI shows it for apps; a program that takes a secret (the lock screen, the login screen) draws these same keys in its own
//! window instead, so what is typed there never passes through another program.
use crate::ui::{self, keymap, Theme};
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect, ImageId};

/// A key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Char(char),
    Shift,
    Backspace,
    Space,
    Enter,
    /// To the symbols (true) or back to the letters.
    Symbols(bool),
    /// From the symbols to the more symbols (true) or back.
    More(bool),
}

/// Which keys show.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Layer {
    pub symbols: bool,
    /// The next letter is a capital.
    pub shift: bool,
    /// The second page of symbols (with `symbols`).
    pub more: bool,
}

const LETTERS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
const SYMBOLS: [&str; 3] = ["1234567890", "@#$_&-+()/", "*\"':;!?"];
const MORE: [&str; 3] = ["[]{}#%^*+=", "_\\|~<>`$&", ".,?!'\"/"];

/// Haptic feedback as a finger goes down on a key (the vibration motor: ms, percent), and how backspace repeats while held (milliseconds before the first repeat and between
/// repeats): the same on every keyboard the system shows (SystemUI's and the lock screen's).
pub const KEY_BUZZ: (u32, u8) = (12, 45);
pub const REPEAT_AFTER_MS: u64 = 400;
pub const REPEAT_EVERY_MS: u64 = 60;

/// How high the keys' part of a keyboard `w` wide is (four rows and the gaps).
pub fn keys_height(w: i32) -> i32 {
    let (kh, gap) = sizes(w);
    4 * kh + 5 * gap
}

/// How wide the keyboard is on a screen `w` x `h`: the screen's width, but on a wide screen three fifths of it, and never so wide that the keys take more than
/// 45 % of the screen's height (a short screen keeps room for what is typed into).
pub fn width_on(w: i32, h: i32) -> i32 {
    let mut kw = if h > w { w } else { w * 3 / 5 };
    while kw > 160 && keys_height(kw) > h * 45 / 100 {
        kw -= 4;
    }
    kw
}

/// The widest keyboard, no wider than `w`, whose keys fit in `h`.
pub fn width_within(w: i32, h: i32) -> i32 {
    let mut kw = w;
    while kw > 160 && keys_height(kw) > h {
        kw -= 4;
    }
    kw
}

fn sizes(w: i32) -> (i32, i32) {
    let gap = (w / 90).max(4);
    // (a key is 47/300 of the keyboard's width high: higher than wide ones look, for a thumb, and not so high that the keyboard looks stretched)
    (w * 47 / 300, gap)
}

/// The keys of `layer` on a keyboard `w` wide (its own coordinates, from its top).
pub fn keys(layer: Layer, w: i32) -> Vec<(Rect, Key)> {
    let (kh, gap) = sizes(w);
    let rows = if !layer.symbols { LETTERS } else if layer.more { MORE } else { SYMBOLS };
    let unit = (w - gap) / 10; // a character key and the gap after it
    let kw = unit - gap;
    let mut v = Vec::with_capacity(34);
    let row_y = |r: i32| gap + r * (kh + gap);
    // the first two rows: characters, the second set in by half a key when it is shorter
    for (r, chars) in rows[..2].iter().enumerate() {
        let n = chars.chars().count() as i32;
        let x0 = gap + (10 - n) * unit / 2;
        for (i, c) in chars.chars().enumerate() {
            v.push((Rect::new(x0 + i as i32 * unit, row_y(r as i32), kw, kh), Key::Char(c)));
        }
    }
    // the third: shift (on the letters) or the other symbols page, its characters, backspace; the outer keys share what is left at the sides
    let n = rows[2].chars().count() as i32;
    let side = (w - 4 * gap - (n * unit - gap)) / 2;
    let y = row_y(2);
    v.push((Rect::new(gap, y, side, kh), if layer.symbols { Key::More(!layer.more) } else { Key::Shift }));
    for (i, c) in rows[2].chars().enumerate() {
        v.push((Rect::new(2 * gap + side + i as i32 * unit, y, kw, kh), Key::Char(c)));
    }
    v.push((Rect::new(w - gap - side, y, side, kh), Key::Backspace));
    // the fourth: the other layer, ',', space, '.', enter
    let y = row_y(3);
    let (sym, enter) = (unit * 3 / 2 - gap, unit * 3 / 2 - gap);
    let mut x = gap;
    v.push((Rect::new(x, y, sym, kh), Key::Symbols(!layer.symbols)));
    x += sym + gap;
    v.push((Rect::new(x, y, kw, kh), Key::Char(',')));
    x += unit;
    let space = w - gap - enter - gap - unit - x;
    v.push((Rect::new(x, y, space, kh), Key::Space));
    x += space + gap;
    v.push((Rect::new(x, y, kw, kh), Key::Char('.')));
    x += unit;
    v.push((Rect::new(x, y, w - gap - x, kh), Key::Enter));
    v
}

/// The key at (x, y) (keyboard coordinates): the one under the finger, else the nearest in its row (a finger in a gap still types).
pub fn key_at(keys: &[(Rect, Key)], x: i32, y: i32) -> Option<usize> {
    if let Some(i) = keys.iter().position(|(r, _)| r.contains(x, y)) {
        return Some(i);
    }
    let dist = |r: &Rect| {
        let dx = if x < r.x { r.x - x } else if x >= r.right() { x - r.right() + 1 } else { 0 };
        let dy = if y < r.y { r.y - y } else if y >= r.bottom() { y - r.bottom() + 1 } else { 0 };
        dx * dx + dy * dy
    };
    let (i, d) = keys.iter().enumerate().map(|(i, (r, _))| (i, dist(r))).min_by_key(|k| k.1)?;
    let (_, gap) = sizes(keys.last().map(|k| k.0.right()).unwrap_or(0) + 8);
    (d <= gap * gap * 4).then_some(i)
}

/// What a key sends: the key codes (and modifiers) for the app, and the layer after it. A character in the wrong case for the layer is typed as the layer shows it.
pub fn press(layer: Layer, key: Key) -> (Option<(u32, u32)>, Layer) {
    match key {
        Key::Char(c) => {
            let c = if layer.shift && !layer.symbols { c.to_ascii_uppercase() } else { c };
            (keymap::key_of(c), Layer { shift: false, ..layer })
        }
        Key::Shift => (None, Layer { shift: !layer.shift, ..layer }),
        Key::Backspace => (Some((keymap::BACKSPACE, 0)), layer),
        Key::Space => (Some((keymap::SPACE, 0)), layer),
        Key::Enter => (Some((keymap::ENTER, 0)), layer),
        Key::Symbols(s) => (None, Layer { symbols: s, shift: false, more: false }),
        Key::More(m) => (None, Layer { more: m, shift: false, ..layer }),
    }
}

/// The keys drawn (keyboard coordinates), `pressed` lit (several fingers may be down).
/// The keyboard's ground, and its keys' greys (letters and space; the keys that do something else).
pub const GROUND: u32 = 0x141414;
const KEY: u32 = 0x333333;
const KEY_OTHER: u32 = 0x262626;
const INK: u32 = 0xFFFFFF;

/// The keys on their ground, as a list of their own.
pub fn draw(t: &Theme, layer: Layer, keys: &[(Rect, Key)], pressed: &[usize]) -> CommandList {
    let mut l = CommandList::new();
    draw_into(&mut l, t, layer, keys, pressed);
    l
}

/// The keys drawn into `l`, after what it has, on a ground just round them.
pub fn draw_into(l: &mut CommandList, t: &Theme, layer: Layer, keys: &[(Rect, Key)], pressed: &[usize]) {
    let gap = keys.first().map_or(4, |(r, _)| (r.h / 7).max(4));
    let around = keys.iter().fold(None::<Rect>, |b, (r, _)| Some(b.map_or(*r, |b| b.union(r)))).unwrap_or_default().inflate(gap);
    draw_on(l, t, layer, keys, pressed, around, None);
}

/// The keyboard: `ground` filled with the keyboard's ground, then the keys over it. Every keyboard the system shows draws through here (SystemUI's for the apps, the
/// lock screen's and the login screen's), so they are one keyboard. `backdrop`: the blurred wallpaper as the window holds it and where it lies in the window; a lit key
/// then shows it under the accent's tint, as the toolkit's accent controls do, and is the solid accent without it.
pub fn draw_on(l: &mut CommandList, t: &Theme, layer: Layer, keys: &[(Rect, Key)], pressed: &[usize], ground: Rect, backdrop: Option<(ImageId, Rect)>) {
    let _ = l.fill(ground, GROUND);
    for (i, &(r, k)) in keys.iter().enumerate() {
        let on = pressed.contains(&i) || (k == Key::Shift && layer.shift);
        match backdrop {
            Some((id, at)) if on => {
                let _ = l.push_clip(r);
                let _ = l.blit_scaled(id, at, 0, 255);
                let _ = l.fill_round(r, 0, t.accent, t.tile_alpha as u32);
                let _ = l.pop_clip();
            }
            _ => {
                let c = if on { t.accent } else if matches!(k, Key::Char(_) | Key::Space) { KEY } else { KEY_OTHER };
                let _ = l.fill(r, c);
            }
        }
        let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
        let s = r.h / 5;
        let lw = (r.h / 26).max(3);
        let mut line = |a: (i32, i32), b: (i32, i32)| {
            let _ = l.line((a.0 * 16, a.1 * 16), (b.0 * 16, b.1 * 16), lw * 16, INK, 255);
        };
        match k {
            Key::Char(ch) => {
                let ch = if layer.shift && !layer.symbols { ch.to_ascii_uppercase() } else { ch };
                let mut b = [0u8; 4];
                label(l, r, FaceId::Large, ch.encode_utf8(&mut b));
            }
            Key::Space => {}
            Key::Symbols(true) => label(l, r, FaceId::Body, "&123"),
            Key::Symbols(false) => label(l, r, FaceId::Body, "abcd"),
            Key::More(true) => label(l, r, FaceId::Body, "1/2"),
            Key::More(false) => label(l, r, FaceId::Body, "2/2"),
            // (the typeface has no arrows: they are lines)
            Key::Shift => {
                line((cx - s, cy), (cx, cy - s));
                line((cx, cy - s), (cx + s, cy));
                line((cx, cy - s), (cx, cy + s));
            }
            Key::Backspace => {
                line((cx - s, cy), (cx + s, cy));
                line((cx - s, cy), (cx - s / 2, cy - s / 2));
                line((cx - s, cy), (cx - s / 2, cy + s / 2));
            }
            Key::Enter => {
                line((cx + s, cy - s), (cx + s, cy + s / 2));
                line((cx + s, cy + s / 2), (cx - s, cy + s / 2));
                line((cx - s, cy + s / 2), (cx - s / 2, cy));
                line((cx - s, cy + s / 2), (cx - s / 2, cy + s));
            }
        }
    }
}

fn label(l: &mut CommandList, r: Rect, face: FaceId, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, INK, 255, s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_fill_the_keyboard_without_overlapping_and_every_one_is_reachable() {
        for w in [1080, 720, 400] {
            for layer in [Layer::default(), Layer { symbols: true, ..Layer::default() }, Layer { symbols: true, more: true, shift: false }] {
                let k = keys(layer, w);
                let n2 = if layer.symbols && !layer.more { 10 } else { 9 };
                assert_eq!(k.len(), 10 + n2 + 2 + 7 + 5);
                for (i, (a, _)) in k.iter().enumerate() {
                    assert!(a.x >= 0 && a.right() <= w && a.bottom() <= keys_height(w) && a.w > 0, "{w} {a:?}");
                    for (b, _) in &k[i + 1..] {
                        assert!(a.intersect(b).is_empty(), "{a:?} {b:?}");
                    }
                    // a finger on its middle finds it
                    assert_eq!(key_at(&k, a.x + a.w / 2, a.y + a.h / 2), Some(i));
                }
                // every character the layer shows can be typed
                for (_, key) in &k {
                    if let Key::Char(c) = key {
                        assert!(keymap::key_of(*c).is_some(), "{c}");
                    }
                }
            }
        }
        // a finger in the gap between two keys still types; far below the keys, nothing
        let k = keys(Layer::default(), 1080);
        let (q, w) = (k[0].0, k[1].0);
        assert!(matches!(key_at(&k, (q.right() + w.x) / 2, q.y + 10), Some(0 | 1)));
        assert_eq!(key_at(&k, 500, keys_height(1080) + 200), None);
        // a phone in portrait: the screen's width; a short wide screen: narrower, the keys under half its height
        assert_eq!(width_on(1080, 2340), 1080);
        let kw = width_on(1024, 768);
        assert!(kw <= 1024 * 3 / 5 && keys_height(kw) <= 768 * 45 / 100, "{kw}");
        assert!(keys_height(width_within(1024, 300)) <= 300);
    }

    #[test]
    fn keys_send_the_apps_key_codes_and_shift_makes_one_capital() {
        let l = Layer::default();
        let (sent, l) = press(l, Key::Char('a'));
        assert_eq!(sent, Some((30, 0)));
        let (sent, l) = press(l, Key::Shift);
        assert!(sent.is_none() && l.shift);
        let (sent, l) = press(l, Key::Char('a'));
        assert_eq!(sent, Some((30, keymap::SHIFT)), "a capital");
        assert!(!l.shift, "for one letter");
        let (_, l) = press(l, Key::Symbols(true));
        let (sent, l) = press(l, Key::Char('?'));
        assert_eq!(sent, Some((53, keymap::SHIFT)));
        assert!(l.symbols);
        assert_eq!(press(l, Key::Backspace).0, Some((keymap::BACKSPACE, 0)));
        assert_eq!(press(l, Key::Enter).0, Some((keymap::ENTER, 0)));
        assert_eq!(press(l, Key::Space).0, Some((keymap::SPACE, 0)));
        assert!(!press(l, Key::Symbols(false)).1.symbols);
        // and they are drawn, the ground first, then the keys: the pressed one in the accent, the others as they were
        let t = Theme::default();
        let k = keys(l, 1080);
        let a = draw(&t, l, &k, &[]);
        let b = draw(&t, l, &k, &[0]);
        assert_eq!(a.commands()[0], b.commands()[0], "the same ground");
        assert_ne!(a.commands()[1], b.commands()[1], "the first key, pressed");
        assert_eq!(a.commands().len(), b.commands().len());
        assert_eq!(a.commands()[2..], b.commands()[2..], "nothing else changes");
    }

    #[test]
    fn the_three_layers_type_every_printable_character() {
        let mut typed: Vec<char> = Vec::new();
        for layer in [Layer::default(), Layer { shift: true, ..Layer::default() }, Layer { symbols: true, ..Layer::default() }, Layer { symbols: true, more: true, shift: false }] {
            for (_, k) in keys(layer, 1080) {
                if let Key::Char(c) = k {
                    typed.push(if layer.shift { c.to_ascii_uppercase() } else { c });
                }
            }
        }
        for c in ' '..='~' {
            assert!(c == ' ' || typed.contains(&c), "{c:?} cannot be typed");
        }
        // the page keys: letters -> symbols -> more -> symbols -> letters
        let l = press(Layer::default(), Key::Symbols(true)).1;
        let l = press(l, Key::More(true)).1;
        assert!(l.symbols && l.more);
        assert!(keys(l, 1080).iter().any(|k| k.1 == Key::More(false)));
        let l = press(l, Key::More(false)).1;
        assert!(l.symbols && !l.more);
        assert_eq!(press(press(l, Key::More(true)).1, Key::Symbols(false)).1, Layer::default());
    }
}
